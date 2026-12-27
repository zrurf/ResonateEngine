//! Vulkan logical device creation, queue handles, and native buffer
//! allocation.

use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::ffi::{CStr, CString, c_void};
use std::hash::BuildHasherDefault;
use std::mem::size_of;
use std::sync::Arc;

use resonate_rhi::{
    AcquireResult, AllocationDesc, AllocationHandle, AlphaMode, BackendDevice, BackendKind,
    Barrier, BufferDesc, BufferHandle, BufferUsage, ClearColorValue, CommandListHandle,
    CommandPoolDesc, CommandPoolHandle, DefragmentationOptions, DefragmentationStats,
    DefragmentationStrategy, DepthStencilResolveMode, DeviceDesc, FenceHandle, FramebufferDesc,
    FramebufferHandle, MemoryHeapInfo, MemoryInfo, MemoryKind, PipelineCacheDesc,
    PipelineCacheHandle, PresentMode, PresentResult, PresentWaitResult, QueryPoolDesc,
    QueryPoolHandle, QueryType, QueueHandle, QueueKind, RenderPassBeginInfo, RenderPassDesc,
    RenderPassHandle, RhiError, SamplerDesc, SamplerHandle, SubmitInfo, SubpassDependencyEndpoint,
    SurfaceCaps, SurfaceDesc, SurfaceHandle, SwapchainDesc, SwapchainHandle, SwapchainInfo,
    TextureDesc, TextureDimension, TextureFormat, TextureHandle, TextureUsage, TextureViewDesc,
    TextureViewHandle,
};

use resonate_vma_sys::{
    Allocator as VmaAllocator, DefragmentationAlgorithm, DefragmentationMoveOperation, MemoryClass,
};

use crate::convert::{
    color_space_from_vk, present_mode_from_vk, texture_format_from_vk, texture_usage_from_vk,
    vk_access_flags, vk_address_mode, vk_border_color, vk_color_space, vk_compare_op, vk_filter,
    vk_format, vk_format_aspect_mask, vk_image_aspect, vk_image_layout, vk_image_type,
    vk_image_usage, vk_load_op, vk_mipmap_mode, vk_pipeline_stage, vk_present_mode,
    vk_sample_count, vk_store_op, vk_view_type,
};
use crate::convert::{
    vk_blend_factor, vk_blend_operation, vk_cull_mode, vk_descriptor_type, vk_dynamic_state,
    vk_front_face, vk_index_type, vk_polygon_mode, vk_primitive_topology, vk_shader_stage_flags,
    vk_vertex_format,
};
use crate::ffi::{
    CORE_FEATURE_PIPELINE_STATISTICS_QUERY, PFN_vkAllocateCommandBuffers, PFN_vkBeginCommandBuffer,
    PFN_vkCmdBeginRenderPass, PFN_vkCmdEndRenderPass, PFN_vkCmdNextSubpass,
    PFN_vkCmdPipelineBarrier, PFN_vkCreateBuffer, PFN_vkCreateCommandPool, PFN_vkCreateFence,
    PFN_vkCreateFramebuffer, PFN_vkCreateImage, PFN_vkCreateImageView, PFN_vkCreateRenderPass,
    PFN_vkCreateRenderPass2, PFN_vkCreateSampler, PFN_vkCreateSemaphore, PFN_vkDestroyBuffer,
    PFN_vkDestroyCommandPool, PFN_vkDestroyDevice, PFN_vkDestroyFence, PFN_vkDestroyFramebuffer,
    PFN_vkDestroyImage, PFN_vkDestroyImageView, PFN_vkDestroyRenderPass, PFN_vkDestroySampler,
    PFN_vkDestroySemaphore, PFN_vkDeviceWaitIdle, PFN_vkEndCommandBuffer, PFN_vkFreeCommandBuffers,
    PFN_vkGetBufferMemoryRequirements, PFN_vkGetDeviceQueue, PFN_vkGetFenceStatus,
    PFN_vkGetImageMemoryRequirements, PFN_vkGetPhysicalDeviceMemoryProperties2,
    PFN_vkGetSemaphoreCounterValue, PFN_vkQueueSubmit, PFN_vkResetCommandPool, PFN_vkResetFences,
    PFN_vkWaitForFences, PFN_vkWaitSemaphores, VK_API_VERSION_1_1, VK_API_VERSION_1_2,
    VK_ATTACHMENT_LOAD_OP_DONT_CARE, VK_ATTACHMENT_LOAD_OP_LOAD, VK_ATTACHMENT_STORE_OP_DONT_CARE,
    VK_ATTACHMENT_STORE_OP_STORE, VK_ATTACHMENT_UNUSED, VK_BUFFER_USAGE_INDEX_BUFFER_BIT,
    VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT,
    VK_BUFFER_USAGE_TRANSFER_DST_BIT, VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
    VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT, VK_BUFFER_USAGE_VERTEX_BUFFER_BIT,
    VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT, VK_COMMAND_LEVEL_PRIMARY, VK_COMPARE_OP_ALWAYS,
    VK_COMPONENT_SWIZZLE_IDENTITY, VK_DEPENDENCY_BY_REGION_BIT, VK_IMAGE_ASPECT_DEPTH_BIT,
    VK_IMAGE_ASPECT_STENCIL_BIT, VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT,
    VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_DEPTH_STENCIL_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
    VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_TILING_OPTIMAL, VK_MEMORY_HEAP_DEVICE_LOCAL_BIT,
    VK_NOT_READY, VK_PIPELINE_BIND_POINT_GRAPHICS, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
    VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_QUEUE_COMPUTE_BIT,
    VK_QUEUE_FAMILY_IGNORED, VK_QUEUE_GRAPHICS_BIT, VK_QUEUE_TRANSFER_BIT,
    VK_RESOLVE_MODE_AVERAGE_BIT, VK_RESOLVE_MODE_MAX_BIT, VK_RESOLVE_MODE_MIN_BIT,
    VK_RESOLVE_MODE_NONE, VK_RESOLVE_MODE_SAMPLE_ZERO_BIT, VK_SEMAPHORE_TYPE_TIMELINE,
    VK_SHARING_MODE_EXCLUSIVE, VK_STRUCTURE_TYPE_ATTACHMENT_DESCRIPTION_2,
    VK_STRUCTURE_TYPE_ATTACHMENT_REFERENCE_2, VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
    VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER, VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
    VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
    VK_STRUCTURE_TYPE_FENCE_CREATE_INFO, VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
    VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
    VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, VK_STRUCTURE_TYPE_MEMORY_BARRIER,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_PROPERTIES_2,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
    VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
    VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO_2, VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
    VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
    VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO, VK_STRUCTURE_TYPE_SUBMIT_INFO,
    VK_STRUCTURE_TYPE_SUBPASS_DEPENDENCY_2, VK_STRUCTURE_TYPE_SUBPASS_DESCRIPTION_2,
    VK_STRUCTURE_TYPE_SUBPASS_DESCRIPTION_DEPTH_STENCIL_RESOLVE,
    VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO, VK_SUBPASS_CONTENTS_INLINE,
    VK_SUBPASS_EXTERNAL, VK_SUCCESS, VkAttachmentDescription, VkAttachmentDescription2,
    VkAttachmentReference, VkAttachmentReference2, VkBuffer, VkBufferCreateInfo,
    VkBufferMemoryBarrier, VkClearValue, VkCommandBuffer, VkCommandBufferAllocateInfo,
    VkCommandBufferBeginInfo, VkCommandPool, VkCommandPoolCreateInfo, VkComponentMapping, VkDevice,
    VkDeviceCreateInfo, VkDeviceQueueCreateInfo, VkExtent2D, VkExtent3D, VkFence,
    VkFenceCreateInfo, VkFramebuffer, VkFramebufferCreateInfo, VkImage, VkImageCreateInfo,
    VkImageMemoryBarrier, VkImageSubresourceRange, VkImageView, VkImageViewCreateInfo,
    VkMemoryBarrier, VkMemoryRequirements, VkOffset2D, VkPhysicalDeviceMemoryBudgetPropertiesEXT,
    VkPhysicalDeviceMemoryProperties, VkPhysicalDeviceMemoryProperties2,
    VkPhysicalDeviceVulkan11Features, VkPhysicalDeviceVulkan12Features, VkQueue, VkRect2D,
    VkRenderPass, VkRenderPassBeginInfo, VkRenderPassCreateInfo, VkRenderPassCreateInfo2,
    VkSampler, VkSamplerCreateInfo, VkSemaphore, VkSemaphoreCreateInfo, VkSemaphoreTypeCreateInfo,
    VkSemaphoreWaitInfo, VkSubmitInfo, VkSubpassDependency, VkSubpassDependency2,
    VkSubpassDescription, VkSubpassDescription2, VkSubpassDescriptionDepthStencilResolve,
    VkTimelineSemaphoreSubmitInfo, handle_to_ptr,
};
#[cfg(windows)]
use crate::ffi::{
    GetModuleHandleW, VK_STRUCTURE_TYPE_WIN32_SURFACE_CREATE_INFO_KHR, VkWin32SurfaceCreateInfoKHR,
};
use crate::ffi::{
    PFN_vkAcquireNextImageKHR, PFN_vkCmdClearColorImage, PFN_vkCmdClearDepthStencilImage,
    PFN_vkCmdCopyBuffer, PFN_vkCmdCopyBufferToImage, PFN_vkCmdCopyImage,
    PFN_vkCmdCopyImageToBuffer, PFN_vkCmdFillBuffer, PFN_vkCmdResolveImage,
    PFN_vkCreateSwapchainKHR, PFN_vkDestroySwapchainKHR, PFN_vkGetSwapchainImagesKHR,
    PFN_vkQueuePresentKHR, PFN_vkQueueWaitIdle, PFN_vkWaitForPresentKHR,
    VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR, VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR,
    VK_COMPOSITE_ALPHA_POST_MULTIPLIED_BIT_KHR, VK_COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT_KHR,
    VK_ERROR_OUT_OF_DATE_KHR, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_ID_FEATURES_KHR,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_WAIT_FEATURES_KHR,
    VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SWAPCHAIN_MAINTENANCE_1_FEATURES_KHR,
    VK_STRUCTURE_TYPE_PRESENT_ID_KHR, VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
    VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
    VK_STRUCTURE_TYPE_SWAPCHAIN_PRESENT_FENCE_INFO_KHR, VK_SUBOPTIMAL_KHR,
    VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR, VK_TIMEOUT, VkBufferCopy, VkBufferImageCopy,
    VkClearColorValue, VkClearDepthStencilValue, VkImageCopy, VkImageResolve,
    VkImageSubresourceLayers, VkOffset3D, VkPhysicalDevicePresentIdFeaturesKHR,
    VkPhysicalDevicePresentWaitFeaturesKHR, VkPhysicalDeviceSwapchainMaintenance1FeaturesKHR,
    VkPresentIdKHR, VkPresentInfoKHR, VkSurfaceKHR, VkSwapchainCreateInfoKHR, VkSwapchainKHR,
    VkSwapchainPresentFenceInfoKHR,
};
use crate::ffi::{
    PFN_vkAllocateDescriptorSets, PFN_vkCmdBindDescriptorSets, PFN_vkCmdBindIndexBuffer,
    PFN_vkCmdBindPipeline, PFN_vkCmdBindVertexBuffers, PFN_vkCmdDispatch,
    PFN_vkCmdDispatchIndirect, PFN_vkCmdDraw, PFN_vkCmdDrawIndexed, PFN_vkCmdDrawIndexedIndirect,
    PFN_vkCmdDrawIndirect, PFN_vkCmdPushConstants, PFN_vkCmdSetScissor, PFN_vkCmdSetViewport,
    PFN_vkCreateComputePipelines, PFN_vkCreateDescriptorPool, PFN_vkCreateDescriptorSetLayout,
    PFN_vkCreateGraphicsPipelines, PFN_vkCreatePipelineLayout, PFN_vkCreateShaderModule,
    PFN_vkDestroyDescriptorPool, PFN_vkDestroyDescriptorSetLayout, PFN_vkDestroyPipeline,
    PFN_vkDestroyPipelineLayout, PFN_vkDestroyShaderModule, PFN_vkUpdateDescriptorSets,
    VK_BLEND_FACTOR_ONE, VK_BLEND_FACTOR_ZERO, VK_BLEND_OP_ADD,
    VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT, VK_IMAGE_LAYOUT_GENERAL,
    VK_PIPELINE_BIND_POINT_COMPUTE, VK_SHADER_STAGE_COMPUTE_BIT, VK_SHADER_STAGE_FRAGMENT_BIT,
    VK_SHADER_STAGE_VERTEX_BIT, VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
    VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
    VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO,
    VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
    VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
    VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
    VK_VERTEX_INPUT_RATE_INSTANCE, VK_VERTEX_INPUT_RATE_VERTEX, VkComputePipelineCreateInfo,
    VkDescriptorBufferInfo, VkDescriptorImageInfo, VkDescriptorPool, VkDescriptorPoolCreateInfo,
    VkDescriptorPoolSize, VkDescriptorSet, VkDescriptorSetAllocateInfo, VkDescriptorSetLayout,
    VkDescriptorSetLayoutBinding, VkDescriptorSetLayoutBindingFlagsCreateInfo,
    VkDescriptorSetLayoutCreateInfo, VkGraphicsPipelineCreateInfo, VkPipeline, VkPipelineCache,
    VkPipelineColorBlendAttachmentState, VkPipelineColorBlendStateCreateInfo,
    VkPipelineDepthStencilStateCreateInfo, VkPipelineDynamicStateCreateInfo,
    VkPipelineInputAssemblyStateCreateInfo, VkPipelineLayout, VkPipelineLayoutCreateInfo,
    VkPipelineMultisampleStateCreateInfo, VkPipelineRasterizationStateCreateInfo,
    VkPipelineShaderStageCreateInfo, VkPipelineVertexInputStateCreateInfo,
    VkPipelineViewportStateCreateInfo, VkPushConstantRange, VkShaderModule,
    VkShaderModuleCreateInfo, VkStencilOpState, VkVertexInputAttributeDescription,
    VkVertexInputBindingDescription, VkViewport, VkWriteDescriptorSet,
};
use crate::ffi::{
    PFN_vkCmdBeginDebugUtilsLabelEXT, PFN_vkCmdBeginQuery, PFN_vkCmdEndDebugUtilsLabelEXT,
    PFN_vkCmdEndQuery, PFN_vkCmdInsertDebugUtilsLabelEXT, PFN_vkCmdWriteTimestamp,
    PFN_vkCreatePipelineCache, PFN_vkCreateQueryPool, PFN_vkDestroyPipelineCache,
    PFN_vkDestroyQueryPool, PFN_vkGetPipelineCacheData, PFN_vkGetQueryPoolResults,
    PFN_vkMergePipelineCaches, PFN_vkResetQueryPool, VK_INCOMPLETE, VK_QUERY_RESULT_64_BIT,
    VK_QUERY_RESULT_WITH_AVAILABILITY_BIT, VK_QUERY_TYPE_OCCLUSION,
    VK_QUERY_TYPE_PIPELINE_STATISTICS, VK_QUERY_TYPE_TIMESTAMP,
    VK_STRUCTURE_TYPE_DEBUG_UTILS_LABEL_EXT, VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
    VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO, VkDebugUtilsLabelEXT, VkPipelineCacheCreateInfo,
    VkQueryPool, VkQueryPoolCreateInfo,
};
#[cfg(target_os = "android")]
use crate::ffi::{
    VK_STRUCTURE_TYPE_ANDROID_SURFACE_CREATE_INFO_KHR, VkAndroidSurfaceCreateInfoKHR,
};
use crate::instance::InstanceInner;
use resonate_rhi::{
    BindingDesc, BindingLayoutDesc, BindingLayoutHandle, BindingResource, BindingSetHandle,
    BindingSetWrite, BindingType, BufferTextureCopy, ComputePipelineDesc, ComputePipelineHandle,
    EncoderKind, GraphicsPipelineDesc, GraphicsPipelineHandle, IndexFormat, PipelineLayoutDesc,
    PipelineLayoutHandle, Rect2D, ShaderModuleDesc, ShaderModuleHandle, ShaderStage,
    ShaderStageFlags, TextureClear, TextureClearValue, TextureCopy, TextureResolve, VertexStepMode,
    Viewport,
};

#[derive(Debug)]
struct DeviceQueueResource {
    raw: VkQueue,
    kind: QueueKind,
}

type FastHashMap<K, V> = hashbrown::HashMap<K, V, BuildHasherDefault<DefaultHasher>>;

#[derive(Debug)]
struct NativeBuffer {
    raw: VkBuffer,
    allocation: resonate_vma_sys::Allocation,
    allocation_size: u64,
    memory_type_index: u32,
    size: u64,
    usage_flags: u32,
    mapped: bool,
    owns_allocation: bool,
    explicit_allocation: Option<AllocationHandle>,
}

#[derive(Debug)]
struct NativeImage {
    raw: VkImage,
    allocation: Option<resonate_vma_sys::Allocation>,
    allocation_size: u64,
    memory_type_index: u32,
    format: TextureFormat,
    dimension: TextureDimension,
    width: u32,
    height: u32,
    depth_or_layers: u32,
    owned: bool,
    owns_allocation: bool,
    explicit_allocation: Option<AllocationHandle>,
    needs_initial_transition: bool,
}

#[derive(Debug)]
struct NativeAllocation {
    allocation: resonate_vma_sys::Allocation,
    mapped: bool,
    host_visible: bool,
    bound_buffer: Option<BufferHandle>,
    bound_texture: Option<TextureHandle>,
}

#[derive(Debug, Clone, Copy)]
struct DefragBufferSnapshot {
    handle: BufferHandle,
    raw: VkBuffer,
    size: u64,
    usage_flags: u32,
    mapped: bool,
}

#[derive(Debug, Clone, Copy)]
struct DefragAllocationSnapshot {
    handle: AllocationHandle,
    size: u64,
    mapped: bool,
    host_visible: bool,
    bound_buffer: Option<BufferHandle>,
    bound_texture: Option<TextureHandle>,
}

#[derive(Debug, Clone, Copy)]
struct DefragPendingBuffer {
    handle: BufferHandle,
    old_raw: VkBuffer,
    new_raw: VkBuffer,
    src_vma: u64,
}

#[derive(Debug, Clone, Copy)]
struct DefragGpuCopy {
    src: VkBuffer,
    dst: VkBuffer,
    size: u64,
}

#[derive(Debug)]
struct NativeSurface {
    raw: crate::ffi::VkSurfaceKHR,
}

#[derive(Debug, Clone)]
struct NativeSwapchain {
    raw: VkSwapchainKHR,
    surface: SurfaceHandle,
    images: Vec<TextureHandle>,
    render_finished_semaphores: Vec<VkSemaphore>,
    acquired_image: Option<u32>,
    acquire_semaphore_pending: Option<VkSemaphore>,
    acquired_used_by_submit: bool,
    render_finished_pending: Option<u32>,
    image_acquire_semaphores: Vec<Option<VkSemaphore>>,
    free_acquire_semaphores: Vec<VkSemaphore>,
    retired_semaphores: Vec<VkSemaphore>,
}

fn take_swapchain_semaphores(native: &mut NativeSwapchain) -> Vec<VkSemaphore> {
    let mut semaphores = Vec::new();
    semaphores.append(&mut native.render_finished_semaphores);
    semaphores.append(&mut native.free_acquire_semaphores);
    for slot in &mut native.image_acquire_semaphores {
        if let Some(semaphore) = slot.take() {
            semaphores.push(semaphore);
        }
    }
    if let Some(semaphore) = native.acquire_semaphore_pending.take() {
        semaphores.push(semaphore);
    }
    semaphores.append(&mut native.retired_semaphores);
    semaphores
}

fn new_native_swapchain(
    raw: VkSwapchainKHR,
    surface: SurfaceHandle,
    images: Vec<TextureHandle>,
    render_finished_semaphores: Vec<VkSemaphore>,
) -> NativeSwapchain {
    let image_acquire_semaphores = vec![None; images.len()];
    NativeSwapchain {
        raw,
        surface,
        images,
        render_finished_semaphores,
        acquired_image: None,
        acquire_semaphore_pending: None,
        acquired_used_by_submit: false,
        render_finished_pending: None,
        image_acquire_semaphores,
        free_acquire_semaphores: Vec::new(),
        retired_semaphores: Vec::new(),
    }
}

#[derive(Debug)]
struct NativeImageView {
    raw: VkImageView,
}

#[derive(Debug)]
struct NativeSampler {
    raw: VkSampler,
}

#[derive(Debug)]
struct NativeCommandPool {
    raw: VkCommandPool,
}

#[derive(Debug)]
struct NativeCommandList {
    raw: VkCommandBuffer,
    pool: VkCommandPool,
    pool_handle: CommandPoolHandle,
    recording: bool,
    referenced_buffers: Vec<BufferHandle>,
}

#[derive(Debug)]
enum NativeFence {
    Binary(VkFence),
    Timeline(VkSemaphore),
}

#[derive(Debug)]
struct NativeQueryPool {
    raw: VkQueryPool,
    statistic_count: usize,
}

#[derive(Debug)]
struct NativePipelineCache {
    raw: VkPipelineCache,
}

#[derive(Debug)]
struct NativeRenderPass {
    raw: VkRenderPass,
    color_count: usize,
    has_depth: bool,
    has_depth_resolve: bool,
    resolve_color_indices: Vec<u32>,
}

#[derive(Debug)]
struct NativeFramebuffer {
    raw: VkFramebuffer,
    render_pass: RenderPassHandle,
}

#[derive(Debug, Clone)]
struct NativeShaderModule {
    raw: VkShaderModule,
    stage: i32,
    entry_point: CString,
}

#[derive(Debug)]
struct NativeBindingLayout {
    set_layouts: [VkDescriptorSetLayout; 4],
    bindings: Vec<BindingDesc>,
}

#[derive(Debug)]
struct NativePipelineLayout {
    raw: VkPipelineLayout,
    #[allow(dead_code)]
    binding_layout: BindingLayoutHandle,
}

#[derive(Debug, Clone)]
struct NativeBindingSet {
    pool: VkDescriptorPool,
    sets: [VkDescriptorSet; 4],
    layout: BindingLayoutHandle,
    writes: Vec<BindingSetWrite>,
}

#[derive(Debug)]
struct NativePipeline {
    raw: VkPipeline,
}

enum DescriptorPayload {
    Buffer(VkDescriptorBufferInfo),
    Image(VkDescriptorImageInfo),
}

/// Native Vulkan logical device backend object.
pub struct VulkanDevice {
    inner: Arc<InstanceInner>,
    adapter_index: usize,
    physical_device: *mut c_void,
    raw_device: VkDevice,
    queue_family_index: u32,
    queue_family_flags: u32,
    core_features: crate::ffi::VkPhysicalDeviceFeatures,
    vma_allocator: Option<VmaAllocator>,
    destroy_device: PFN_vkDestroyDevice,
    get_device_queue: PFN_vkGetDeviceQueue,
    create_buffer: PFN_vkCreateBuffer,
    destroy_buffer_fn: PFN_vkDestroyBuffer,
    get_buffer_memory_requirements: PFN_vkGetBufferMemoryRequirements,
    non_coherent_atom_size: u64,
    create_image: PFN_vkCreateImage,
    destroy_image_fn: PFN_vkDestroyImage,
    get_image_memory_requirements: PFN_vkGetImageMemoryRequirements,
    create_image_view: PFN_vkCreateImageView,
    destroy_image_view_fn: PFN_vkDestroyImageView,
    create_sampler_fn: PFN_vkCreateSampler,
    destroy_sampler_fn: PFN_vkDestroySampler,
    create_command_pool_fn: PFN_vkCreateCommandPool,
    destroy_command_pool_fn: PFN_vkDestroyCommandPool,
    reset_command_pool_fn: PFN_vkResetCommandPool,
    allocate_command_buffers: PFN_vkAllocateCommandBuffers,
    free_command_buffers: PFN_vkFreeCommandBuffers,
    begin_command_buffer: PFN_vkBeginCommandBuffer,
    end_command_buffer: PFN_vkEndCommandBuffer,
    create_fence_fn: PFN_vkCreateFence,
    destroy_fence_fn: PFN_vkDestroyFence,
    reset_fences_fn: PFN_vkResetFences,
    wait_for_fences_fn: PFN_vkWaitForFences,
    get_fence_status_fn: PFN_vkGetFenceStatus,
    create_semaphore_fn: PFN_vkCreateSemaphore,
    destroy_semaphore_fn: PFN_vkDestroySemaphore,
    get_semaphore_counter_value_fn: Option<PFN_vkGetSemaphoreCounterValue>,
    wait_semaphores_fn: Option<PFN_vkWaitSemaphores>,
    queue_submit_fn: PFN_vkQueueSubmit,
    device_wait_idle_fn: PFN_vkDeviceWaitIdle,
    cmd_pipeline_barrier_fn: PFN_vkCmdPipelineBarrier,
    create_render_pass_fn: PFN_vkCreateRenderPass,
    create_render_pass2_fn: Option<PFN_vkCreateRenderPass2>,
    destroy_render_pass_fn: PFN_vkDestroyRenderPass,
    create_framebuffer_fn: PFN_vkCreateFramebuffer,
    destroy_framebuffer_fn: PFN_vkDestroyFramebuffer,
    cmd_begin_render_pass_fn: PFN_vkCmdBeginRenderPass,
    cmd_end_render_pass_fn: PFN_vkCmdEndRenderPass,
    cmd_next_subpass_fn: PFN_vkCmdNextSubpass,
    cmd_copy_buffer_fn: PFN_vkCmdCopyBuffer,
    cmd_fill_buffer_fn: PFN_vkCmdFillBuffer,
    cmd_copy_buffer_to_image_fn: PFN_vkCmdCopyBufferToImage,
    cmd_copy_image_to_buffer_fn: PFN_vkCmdCopyImageToBuffer,
    cmd_copy_image_fn: PFN_vkCmdCopyImage,
    cmd_resolve_image_fn: PFN_vkCmdResolveImage,
    cmd_clear_color_image_fn: PFN_vkCmdClearColorImage,
    cmd_clear_depth_stencil_image_fn: PFN_vkCmdClearDepthStencilImage,
    create_shader_module_fn: PFN_vkCreateShaderModule,
    destroy_shader_module_fn: PFN_vkDestroyShaderModule,
    create_descriptor_set_layout_fn: PFN_vkCreateDescriptorSetLayout,
    destroy_descriptor_set_layout_fn: PFN_vkDestroyDescriptorSetLayout,
    create_pipeline_layout_fn: PFN_vkCreatePipelineLayout,
    destroy_pipeline_layout_fn: PFN_vkDestroyPipelineLayout,
    create_descriptor_pool_fn: PFN_vkCreateDescriptorPool,
    destroy_descriptor_pool_fn: PFN_vkDestroyDescriptorPool,
    allocate_descriptor_sets_fn: PFN_vkAllocateDescriptorSets,
    update_descriptor_sets_fn: PFN_vkUpdateDescriptorSets,
    create_graphics_pipelines_fn: PFN_vkCreateGraphicsPipelines,
    create_compute_pipelines_fn: PFN_vkCreateComputePipelines,
    destroy_pipeline_fn: PFN_vkDestroyPipeline,
    cmd_bind_pipeline_fn: PFN_vkCmdBindPipeline,
    cmd_bind_descriptor_sets_fn: PFN_vkCmdBindDescriptorSets,
    cmd_push_constants_fn: PFN_vkCmdPushConstants,
    cmd_bind_vertex_buffers_fn: PFN_vkCmdBindVertexBuffers,
    cmd_bind_index_buffer_fn: PFN_vkCmdBindIndexBuffer,
    cmd_set_viewport_fn: PFN_vkCmdSetViewport,
    cmd_set_scissor_fn: PFN_vkCmdSetScissor,
    cmd_draw_fn: PFN_vkCmdDraw,
    cmd_draw_indexed_fn: PFN_vkCmdDrawIndexed,
    cmd_draw_indirect_fn: PFN_vkCmdDrawIndirect,
    cmd_draw_indexed_indirect_fn: PFN_vkCmdDrawIndexedIndirect,
    cmd_dispatch_fn: PFN_vkCmdDispatch,
    cmd_dispatch_indirect_fn: PFN_vkCmdDispatchIndirect,
    create_query_pool_fn: PFN_vkCreateQueryPool,
    destroy_query_pool_fn: PFN_vkDestroyQueryPool,
    reset_query_pool_fn: Option<PFN_vkResetQueryPool>,
    get_query_pool_results_fn: PFN_vkGetQueryPoolResults,
    cmd_write_timestamp_fn: PFN_vkCmdWriteTimestamp,
    cmd_begin_query_fn: PFN_vkCmdBeginQuery,
    cmd_end_query_fn: PFN_vkCmdEndQuery,
    cmd_begin_debug_utils_label_fn: Option<PFN_vkCmdBeginDebugUtilsLabelEXT>,
    cmd_insert_debug_utils_label_fn: Option<PFN_vkCmdInsertDebugUtilsLabelEXT>,
    cmd_end_debug_utils_label_fn: Option<PFN_vkCmdEndDebugUtilsLabelEXT>,
    create_pipeline_cache_fn: PFN_vkCreatePipelineCache,
    destroy_pipeline_cache_fn: PFN_vkDestroyPipelineCache,
    get_pipeline_cache_data_fn: PFN_vkGetPipelineCacheData,
    merge_pipeline_caches_fn: PFN_vkMergePipelineCaches,
    present_id_enabled: bool,
    present_wait_enabled: bool,
    swapchain_maintenance_enabled: bool,
    wait_for_present_fn: Option<PFN_vkWaitForPresentKHR>,
    create_swapchain_fn: Option<PFN_vkCreateSwapchainKHR>,
    destroy_swapchain_fn: Option<PFN_vkDestroySwapchainKHR>,
    get_swapchain_images_fn: Option<PFN_vkGetSwapchainImagesKHR>,
    acquire_next_image_fn: Option<PFN_vkAcquireNextImageKHR>,
    queue_present_fn: Option<PFN_vkQueuePresentKHR>,
    queue_wait_idle_fn: Option<PFN_vkQueueWaitIdle>,
    swapchain_supported: bool,
    memory_budget_enabled: bool,
    bindless_enabled: bool,
    get_memory_properties2_fn: Option<PFN_vkGetPhysicalDeviceMemoryProperties2>,
    timeline_semaphores: bool,
    host_query_reset: bool,
    queues: Mutex<FastHashMap<QueueHandle, DeviceQueueResource>>,
    allocations: Mutex<FastHashMap<AllocationHandle, NativeAllocation>>,
    buffers: Mutex<FastHashMap<BufferHandle, NativeBuffer>>,
    images: Mutex<FastHashMap<TextureHandle, NativeImage>>,
    image_views: Mutex<FastHashMap<TextureViewHandle, NativeImageView>>,
    samplers: Mutex<FastHashMap<SamplerHandle, NativeSampler>>,
    command_pools: Mutex<FastHashMap<CommandPoolHandle, NativeCommandPool>>,
    command_lists: Mutex<FastHashMap<CommandListHandle, NativeCommandList>>,
    fences: Mutex<FastHashMap<FenceHandle, NativeFence>>,
    query_pools: Mutex<FastHashMap<QueryPoolHandle, NativeQueryPool>>,
    pipeline_caches: Mutex<FastHashMap<PipelineCacheHandle, NativePipelineCache>>,
    render_passes: Mutex<FastHashMap<RenderPassHandle, NativeRenderPass>>,
    framebuffers: Mutex<FastHashMap<FramebufferHandle, NativeFramebuffer>>,
    surfaces: Mutex<FastHashMap<SurfaceHandle, NativeSurface>>,
    swapchains: Mutex<FastHashMap<SwapchainHandle, NativeSwapchain>>,
    shader_modules: Mutex<FastHashMap<ShaderModuleHandle, NativeShaderModule>>,
    binding_layouts: Mutex<FastHashMap<BindingLayoutHandle, NativeBindingLayout>>,
    pipeline_layouts: Mutex<FastHashMap<PipelineLayoutHandle, NativePipelineLayout>>,
    binding_sets: Mutex<FastHashMap<BindingSetHandle, NativeBindingSet>>,
    graphics_pipelines: Mutex<FastHashMap<GraphicsPipelineHandle, NativePipeline>>,
    compute_pipelines: Mutex<FastHashMap<ComputePipelineHandle, NativePipeline>>,
}

// SAFETY: Vulkan handles are externally synchronized by the Rust wrapper.
// Device child resource maps are protected by mutexes and queue submission is
// serialized by the caller as required by the RHI queue contract.
unsafe impl Send for VulkanDevice {}
unsafe impl Sync for VulkanDevice {}

impl std::fmt::Debug for VulkanDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VulkanDevice")
            .field("queue_family_index", &self.queue_family_index)
            .field("queues", &self.queues.lock().len())
            .field("buffers", &self.buffers.lock().len())
            .field("images", &self.images.lock().len())
            .field("image_views", &self.image_views.lock().len())
            .field("samplers", &self.samplers.lock().len())
            .field("command_pools", &self.command_pools.lock().len())
            .field("command_lists", &self.command_lists.lock().len())
            .field("fences", &self.fences.lock().len())
            .field("query_pools", &self.query_pools.lock().len())
            .field("pipeline_caches", &self.pipeline_caches.lock().len())
            .field("render_passes", &self.render_passes.lock().len())
            .field("framebuffers", &self.framebuffers.lock().len())
            .field("surfaces", &self.surfaces.lock().len())
            .field("swapchains", &self.swapchains.lock().len())
            .field("shader_modules", &self.shader_modules.lock().len())
            .field("binding_layouts", &self.binding_layouts.lock().len())
            .field("pipeline_layouts", &self.pipeline_layouts.lock().len())
            .field("binding_sets", &self.binding_sets.lock().len())
            .field("graphics_pipelines", &self.graphics_pipelines.lock().len())
            .field("compute_pipelines", &self.compute_pipelines.lock().len())
            .finish_non_exhaustive()
    }
}

impl Drop for VulkanDevice {
    fn drop(&mut self) {
        if !self.raw_device.is_null() {
            // SAFETY: wait for all queues to become idle before tearing down
            // device-owned child objects.
            unsafe {
                (self.device_wait_idle_fn)(self.raw_device);
            }
        }
        let framebuffers: Vec<NativeFramebuffer> = std::mem::take(&mut *self.framebuffers.lock())
            .into_values()
            .collect();
        for framebuffer in framebuffers {
            // SAFETY: framebuffers were created by this device and are
            // released before their views and render passes.
            unsafe {
                (self.destroy_framebuffer_fn)(self.raw_device, framebuffer.raw, std::ptr::null());
            }
        }
        let graphics_pipelines: Vec<NativePipeline> =
            std::mem::take(&mut *self.graphics_pipelines.lock())
                .into_values()
                .collect();
        let compute_pipelines: Vec<NativePipeline> =
            std::mem::take(&mut *self.compute_pipelines.lock())
                .into_values()
                .collect();
        for pipeline in graphics_pipelines.into_iter().chain(compute_pipelines) {
            // SAFETY: pipelines were created by this device and are released
            // before their layouts, shaders, and render passes.
            unsafe {
                (self.destroy_pipeline_fn)(self.raw_device, pipeline.raw, std::ptr::null());
            }
        }
        let pipeline_caches: Vec<NativePipelineCache> =
            std::mem::take(&mut *self.pipeline_caches.lock())
                .into_values()
                .collect();
        for cache in pipeline_caches {
            // SAFETY: all pipelines using the cache have been destroyed above.
            unsafe {
                (self.destroy_pipeline_cache_fn)(self.raw_device, cache.raw, std::ptr::null());
            }
        }
        let binding_sets: Vec<NativeBindingSet> = std::mem::take(&mut *self.binding_sets.lock())
            .into_values()
            .collect();
        for binding_set in binding_sets {
            // SAFETY: descriptor pool owns the binding set and was created by
            // this device.
            unsafe {
                (self.destroy_descriptor_pool_fn)(
                    self.raw_device,
                    binding_set.pool,
                    std::ptr::null(),
                );
            }
        }
        let pipeline_layouts: Vec<NativePipelineLayout> =
            std::mem::take(&mut *self.pipeline_layouts.lock())
                .into_values()
                .collect();
        for layout in pipeline_layouts {
            // SAFETY: pipeline layout was created by this device and is
            // released before descriptor set layouts.
            unsafe {
                (self.destroy_pipeline_layout_fn)(self.raw_device, layout.raw, std::ptr::null());
            }
        }
        let binding_layouts: Vec<NativeBindingLayout> =
            std::mem::take(&mut *self.binding_layouts.lock())
                .into_values()
                .collect();
        for layout in binding_layouts {
            for set_layout in layout.set_layouts {
                // SAFETY: descriptor set layout was created by this device.
                unsafe {
                    (self.destroy_descriptor_set_layout_fn)(
                        self.raw_device,
                        set_layout,
                        std::ptr::null(),
                    );
                }
            }
        }
        let shader_modules: Vec<NativeShaderModule> =
            std::mem::take(&mut *self.shader_modules.lock())
                .into_values()
                .collect();
        for module in shader_modules {
            // SAFETY: shader module was created by this device.
            unsafe {
                (self.destroy_shader_module_fn)(self.raw_device, module.raw, std::ptr::null());
            }
        }
        let render_passes: Vec<NativeRenderPass> = std::mem::take(&mut *self.render_passes.lock())
            .into_values()
            .collect();
        for render_pass in render_passes {
            // SAFETY: render passes were created by this device.
            unsafe {
                (self.destroy_render_pass_fn)(self.raw_device, render_pass.raw, std::ptr::null());
            }
        }
        let views: Vec<NativeImageView> = std::mem::take(&mut *self.image_views.lock())
            .into_values()
            .collect();
        for view in views {
            // SAFETY: views were created by this device and are released
            // before their images and the device.
            unsafe {
                (self.destroy_image_view_fn)(self.raw_device, view.raw, std::ptr::null());
            }
        }
        let swapchains: Vec<NativeSwapchain> = std::mem::take(&mut *self.swapchains.lock())
            .into_values()
            .collect();
        let mut swapchains = swapchains;
        for swapchain in &mut swapchains {
            if let Some(destroy) = self.destroy_swapchain_fn {
                // SAFETY: swapchain was created by this device and views are
                // already destroyed.
                unsafe {
                    destroy(self.raw_device, swapchain.raw, std::ptr::null());
                }
            }
            let semaphores = take_swapchain_semaphores(swapchain);
            for semaphore in semaphores {
                // SAFETY: device is idle and this semaphore belongs to the device.
                unsafe {
                    (self.destroy_semaphore_fn)(self.raw_device, semaphore, std::ptr::null());
                }
            }
        }
        let surfaces: Vec<NativeSurface> = std::mem::take(&mut *self.surfaces.lock())
            .into_values()
            .collect();
        if let Some(destroy) = self.inner.destroy_surface {
            for surface in surfaces {
                // SAFETY: surface was created on this instance and all
                // swapchains using it have been destroyed.
                unsafe {
                    destroy(self.inner.raw, surface.raw, std::ptr::null());
                }
            }
        }
        let samplers: Vec<NativeSampler> = std::mem::take(&mut *self.samplers.lock())
            .into_values()
            .collect();
        for sampler in samplers {
            // SAFETY: sampler was created by this device.
            unsafe {
                (self.destroy_sampler_fn)(self.raw_device, sampler.raw, std::ptr::null());
            }
        }
        let images: Vec<NativeImage> = std::mem::take(&mut *self.images.lock())
            .into_values()
            .collect();
        for image in images {
            self.destroy_native_image(&image);
        }
        let fences: Vec<NativeFence> = std::mem::take(&mut *self.fences.lock())
            .into_values()
            .collect();
        for fence in fences {
            // SAFETY: fences were created by this device and are released
            // before device destruction.
            unsafe {
                match fence {
                    NativeFence::Binary(raw) => {
                        (self.destroy_fence_fn)(self.raw_device, raw, std::ptr::null());
                    }
                    NativeFence::Timeline(raw) => {
                        (self.destroy_semaphore_fn)(self.raw_device, raw, std::ptr::null());
                    }
                }
            }
        }
        self.command_lists.lock().clear();
        let pools: Vec<NativeCommandPool> = std::mem::take(&mut *self.command_pools.lock())
            .into_values()
            .collect();
        for pool in pools {
            // SAFETY: command pools were created by this device; destroying a
            // pool frees its command buffers.
            unsafe {
                (self.destroy_command_pool_fn)(self.raw_device, pool.raw, std::ptr::null());
            }
        }
        let query_pools: Vec<NativeQueryPool> = std::mem::take(&mut *self.query_pools.lock())
            .into_values()
            .collect();
        for pool in query_pools {
            // SAFETY: query pools were created by this device.
            unsafe {
                (self.destroy_query_pool_fn)(self.raw_device, pool.raw, std::ptr::null());
            }
        }
        let buffers: Vec<NativeBuffer> = std::mem::take(&mut *self.buffers.lock())
            .into_values()
            .collect();
        for buffer in buffers {
            self.destroy_native_buffer(&buffer);
        }
        let allocations: Vec<NativeAllocation> = std::mem::take(&mut *self.allocations.lock())
            .into_values()
            .collect();
        if let Some(allocator) = self.vma_allocator.as_ref() {
            for allocation in allocations {
                if allocation.mapped {
                    allocator.unmap(allocation.allocation.handle);
                }
                allocator.free_allocation(allocation.allocation.handle);
            }
        }
        self.vma_allocator.take();
        if !self.raw_device.is_null() {
            // SAFETY: all child Vulkan objects are owned by the core device
            // validation layer and destroyed before the backend device.
            unsafe {
                (self.destroy_device)(self.raw_device, std::ptr::null());
            }
            self.raw_device = std::ptr::null_mut();
        }
    }
}

impl VulkanDevice {
    pub fn memory_budget_supported(&self) -> bool {
        self.memory_budget_enabled
    }

    pub fn raw_device(&self) -> *mut c_void {
        self.raw_device
    }

    pub fn physical_device(&self) -> *mut c_void {
        self.physical_device
    }

    pub fn queue_family_index(&self) -> u32 {
        self.queue_family_index
    }

    pub fn queue_family_flags(&self) -> u32 {
        self.queue_family_flags
    }

    pub fn raw_queue(&self, handle: QueueHandle) -> Option<*mut c_void> {
        {
            let queues = self.queues.lock();
            queues.get(&handle).map(|resource| resource.raw.cast())
        }
    }

    pub fn raw_queue_for_kind(&self, kind: QueueKind) -> Option<*mut c_void> {
        let queues = self.queues.lock();
        queues
            .iter()
            .filter(|(_, resource)| resource.kind == kind)
            .min_by_key(|(handle, _)| **handle)
            .map(|(_, resource)| resource.raw.cast())
    }

    pub fn raw_query_pool(&self, handle: QueryPoolHandle) -> Option<*mut c_void> {
        let pools = self.query_pools.lock();
        pools.get(&handle).map(|pool| handle_to_ptr(pool.raw))
    }

    pub fn raw_pipeline_cache(&self, handle: PipelineCacheHandle) -> Option<*mut c_void> {
        let caches = self.pipeline_caches.lock();
        caches.get(&handle).map(|cache| handle_to_ptr(cache.raw))
    }

    pub fn raw_buffer(&self, handle: BufferHandle) -> Option<*mut c_void> {
        {
            let buffers = self.buffers.lock();
            buffers.get(&handle).map(|buffer| handle_to_ptr(buffer.raw))
        }
    }

    pub fn raw_buffer_memory(&self, handle: BufferHandle) -> Option<*mut c_void> {
        let buffers = self.buffers.lock();
        let buffer = buffers.get(&handle)?;
        let allocator = self.vma_allocator.as_ref()?;
        let memory = allocator.device_memory(buffer.allocation.handle);
        (memory != 0).then_some(memory as usize as *mut c_void)
    }

    pub fn buffer_allocation_size(&self, handle: BufferHandle) -> Option<u64> {
        {
            let buffers = self.buffers.lock();
            buffers.get(&handle).map(|buffer| buffer.allocation_size)
        }
    }

    pub fn buffer_memory_type_index(&self, handle: BufferHandle) -> Option<u32> {
        {
            let buffers = self.buffers.lock();
            buffers.get(&handle).map(|buffer| buffer.memory_type_index)
        }
    }

    pub fn buffer_is_mapped(&self, handle: BufferHandle) -> Option<bool> {
        let buffers = self.buffers.lock();
        buffers.get(&handle).map(|buffer| buffer.mapped)
    }

    pub fn raw_image(&self, handle: TextureHandle) -> Option<*mut c_void> {
        {
            let images = self.images.lock();
            images.get(&handle).map(|image| handle_to_ptr(image.raw))
        }
    }

    pub fn raw_image_memory(&self, handle: TextureHandle) -> Option<*mut c_void> {
        let images = self.images.lock();
        let image = images.get(&handle).filter(|image| image.owned)?;
        let allocation = image.allocation.as_ref()?;
        let allocator = self.vma_allocator.as_ref()?;
        let memory = allocator.device_memory(allocation.handle);
        (memory != 0).then_some(memory as usize as *mut c_void)
    }

    pub fn image_allocation_size(&self, handle: TextureHandle) -> Option<u64> {
        {
            let images = self.images.lock();
            {
                images
                    .get(&handle)
                    .filter(|image| image.owned)
                    .map(|image| image.allocation_size)
            }
        }
    }

    pub fn image_memory_type_index(&self, handle: TextureHandle) -> Option<u32> {
        {
            let images = self.images.lock();
            {
                images
                    .get(&handle)
                    .filter(|image| image.owned)
                    .map(|image| image.memory_type_index)
            }
        }
    }

    pub fn raw_image_view(&self, handle: TextureViewHandle) -> Option<*mut c_void> {
        {
            let views = self.image_views.lock();
            views.get(&handle).map(|view| handle_to_ptr(view.raw))
        }
    }

    pub fn raw_sampler(&self, handle: SamplerHandle) -> Option<*mut c_void> {
        {
            let samplers = self.samplers.lock();
            {
                samplers
                    .get(&handle)
                    .map(|sampler| handle_to_ptr(sampler.raw))
            }
        }
    }

    pub fn raw_command_pool(&self, handle: CommandPoolHandle) -> Option<*mut c_void> {
        {
            let pools = self.command_pools.lock();
            pools.get(&handle).map(|pool| handle_to_ptr(pool.raw))
        }
    }

    pub fn raw_fence(&self, handle: FenceHandle) -> Option<*mut c_void> {
        {
            let fences = self.fences.lock();
            {
                fences.get(&handle).map(|fence| match fence {
                    NativeFence::Binary(raw) => handle_to_ptr(*raw),
                    NativeFence::Timeline(raw) => handle_to_ptr(*raw),
                })
            }
        }
    }

    pub fn is_timeline_fence(&self, handle: FenceHandle) -> Option<bool> {
        {
            let fences = self.fences.lock();
            {
                fences
                    .get(&handle)
                    .map(|fence| matches!(fence, NativeFence::Timeline(_)))
            }
        }
    }

    pub fn raw_timeline_semaphore(&self, handle: FenceHandle) -> Option<*mut c_void> {
        {
            let fences = self.fences.lock();
            {
                fences.get(&handle).and_then(|fence| match fence {
                    NativeFence::Timeline(raw) => Some(handle_to_ptr(*raw)),
                    NativeFence::Binary(_) => None,
                })
            }
        }
    }

    pub fn raw_command_list(&self, handle: CommandListHandle) -> Option<*mut c_void> {
        {
            let lists = self.command_lists.lock();
            lists.get(&handle).map(|list| list.raw.cast())
        }
    }

    pub fn raw_render_pass(&self, handle: RenderPassHandle) -> Option<*mut c_void> {
        {
            let passes = self.render_passes.lock();
            passes.get(&handle).map(|pass| handle_to_ptr(pass.raw))
        }
    }

    pub fn raw_framebuffer(&self, handle: FramebufferHandle) -> Option<*mut c_void> {
        {
            let framebuffers = self.framebuffers.lock();
            {
                framebuffers
                    .get(&handle)
                    .map(|framebuffer| handle_to_ptr(framebuffer.raw))
            }
        }
    }

    pub fn swapchain_supported(&self) -> bool {
        self.swapchain_supported
    }

    pub fn raw_surface(&self, handle: SurfaceHandle) -> Option<*mut c_void> {
        {
            let surfaces = self.surfaces.lock();
            {
                surfaces
                    .get(&handle)
                    .map(|surface| handle_to_ptr(surface.raw))
            }
        }
    }

    pub fn raw_swapchain(&self, handle: SwapchainHandle) -> Option<*mut c_void> {
        {
            let swapchains = self.swapchains.lock();
            {
                swapchains
                    .get(&handle)
                    .map(|swapchain| handle_to_ptr(swapchain.raw))
            }
        }
    }

    pub fn raw_shader_module(&self, handle: ShaderModuleHandle) -> Option<*mut c_void> {
        {
            let modules = self.shader_modules.lock();
            modules.get(&handle).map(|module| handle_to_ptr(module.raw))
        }
    }

    pub fn raw_pipeline_layout(&self, handle: PipelineLayoutHandle) -> Option<*mut c_void> {
        {
            let layouts = self.pipeline_layouts.lock();
            layouts.get(&handle).map(|layout| handle_to_ptr(layout.raw))
        }
    }

    pub fn raw_binding_set(&self, handle: BindingSetHandle, group: u32) -> Option<*mut c_void> {
        if group >= 4 {
            return None;
        }
        {
            let sets = self.binding_sets.lock();
            {
                sets.get(&handle)
                    .map(|set| handle_to_ptr(set.sets[group as usize]))
            }
        }
    }

    pub fn raw_graphics_pipeline(&self, handle: GraphicsPipelineHandle) -> Option<*mut c_void> {
        {
            let pipelines = self.graphics_pipelines.lock();
            {
                pipelines
                    .get(&handle)
                    .map(|pipeline| handle_to_ptr(pipeline.raw))
            }
        }
    }

    pub fn raw_compute_pipeline(&self, handle: ComputePipelineHandle) -> Option<*mut c_void> {
        {
            let pipelines = self.compute_pipelines.lock();
            {
                pipelines
                    .get(&handle)
                    .map(|pipeline| handle_to_ptr(pipeline.raw))
            }
        }
    }

    fn destroy_native_image(&self, image: &NativeImage) {
        if !image.owned {
            return;
        }
        // SAFETY: image was created by this device and is no longer owned.
        unsafe {
            (self.destroy_image_fn)(self.raw_device, image.raw, std::ptr::null());
        }
        if image.owns_allocation
            && let Some(allocation) = image.allocation.as_ref()
            && let Some(allocator) = self.vma_allocator.as_ref()
        {
            allocator.free_allocation(allocation.handle);
        }
    }

    fn destroy_native_buffer(&self, buffer: &NativeBuffer) {
        if buffer.mapped
            && let Some(allocator) = self.vma_allocator.as_ref()
        {
            allocator.unmap(buffer.allocation.handle);
        }
        // SAFETY: buffer was created by this device and is no longer owned.
        unsafe {
            (self.destroy_buffer_fn)(self.raw_device, buffer.raw, std::ptr::null());
        }
        if buffer.owns_allocation
            && let Some(allocator) = self.vma_allocator.as_ref()
        {
            allocator.free_allocation(buffer.allocation.handle);
        }
    }

    fn mapped_memory_range(
        &self,
        offset: u64,
        size: u64,
        allocation_size: u64,
    ) -> Result<(u64, u64), RhiError> {
        let end = offset
            .checked_add(size)
            .ok_or_else(|| RhiError::InvalidArgument("mapped range overflows".to_string()))?;
        if size == 0 || end > allocation_size {
            return Err(RhiError::InvalidArgument(format!(
                "mapped range [{offset}, {end}) exceeds allocation size {allocation_size}"
            )));
        }
        let atom = self.non_coherent_atom_size.max(1);
        let aligned_offset = offset / atom * atom;
        let aligned_end = end.div_ceil(atom).saturating_mul(atom).min(allocation_size);
        Ok((aligned_offset, aligned_end - aligned_offset))
    }
}

fn choose_composite_alpha(alpha_mode: AlphaMode, supported: u32) -> u32 {
    let requested = match alpha_mode {
        AlphaMode::Opaque => VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR,
        AlphaMode::Premultiplied => VK_COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT_KHR,
        AlphaMode::Straight => VK_COMPOSITE_ALPHA_POST_MULTIPLIED_BIT_KHR,
        AlphaMode::Inherit => VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR,
    };
    if supported & requested != 0 {
        requested
    } else if supported & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR != 0 {
        VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR
    } else if supported & VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR != 0 {
        VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR
    } else if supported & VK_COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT_KHR != 0 {
        VK_COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT_KHR
    } else if supported & VK_COMPOSITE_ALPHA_POST_MULTIPLIED_BIT_KHR != 0 {
        VK_COMPOSITE_ALPHA_POST_MULTIPLIED_BIT_KHR
    } else {
        VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR
    }
}

fn supported_alpha_modes(supported: u32) -> Vec<AlphaMode> {
    let mut modes = Vec::new();
    if supported & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR != 0 {
        modes.push(AlphaMode::Opaque);
    }
    if supported & VK_COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT_KHR != 0 {
        modes.push(AlphaMode::Premultiplied);
    }
    if supported & VK_COMPOSITE_ALPHA_POST_MULTIPLIED_BIT_KHR != 0 {
        modes.push(AlphaMode::Straight);
    }
    if supported & VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR != 0 {
        modes.push(AlphaMode::Inherit);
    }
    modes
}

fn validate_swapchain_usage(
    raw_caps: &crate::ffi::VkSurfaceCapabilitiesKHR,
    usage: TextureUsage,
) -> Result<(), RhiError> {
    let vk_usage = vk_image_usage(usage);
    if vk_usage & !raw_caps.supported_usage_flags != 0 {
        return Err(RhiError::UnsupportedSwapchainUsage(usage));
    }
    Ok(())
}

fn queue_kind_supported(flags: u32, kind: QueueKind) -> bool {
    match kind {
        QueueKind::Graphics => flags & VK_QUEUE_GRAPHICS_BIT != 0,
        QueueKind::Compute => flags & (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT) != 0,
        QueueKind::Transfer => {
            flags & (VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT | VK_QUEUE_TRANSFER_BIT) != 0
        }
    }
}

fn device_function<T: Copy>(
    inner: &InstanceInner,
    device: VkDevice,
    name: &CStr,
) -> Result<T, RhiError> {
    // SAFETY: `device` is a live VkDevice and `name` is a NUL-terminated
    // Vulkan entry point name.
    let raw = unsafe { (inner.get_device_proc_addr)(device, name.as_ptr()) };
    if raw.is_null() {
        return Err(RhiError::BackendInitFailed(format!(
            "Vulkan device entry point '{}' was not found",
            name.to_string_lossy()
        )));
    }
    if size_of::<T>() != size_of::<*const c_void>() {
        return Err(RhiError::BackendInitFailed(
            "Vulkan device entry point size mismatch".to_string(),
        ));
    }
    // SAFETY: caller guarantees `T` is the exact Vulkan function pointer type.
    Ok(unsafe { std::mem::transmute_copy::<*const c_void, T>(&raw) })
}

fn vma_memory_class(kind: MemoryKind) -> MemoryClass {
    match kind {
        MemoryKind::DeviceLocal => MemoryClass::DeviceLocal,
        MemoryKind::Upload => MemoryClass::Upload,
        MemoryKind::Readback => MemoryClass::Readback,
        MemoryKind::Lazy => MemoryClass::Lazy,
    }
}

fn validate_explicit_allocation_binding(
    allocator: &VmaAllocator,
    allocation: &resonate_vma_sys::Allocation,
    requirements: &VkMemoryRequirements,
) -> Result<(), RhiError> {
    let details = allocator
        .allocation_details(allocation.handle)
        .map_err(|error| {
            RhiError::BackendInitFailed(format!("VMA allocation lookup failed: {error}"))
        })?;
    if details.size < requirements.size {
        return Err(RhiError::InvalidArgument(format!(
            "explicit allocation size {} is smaller than resource requirement {}",
            details.size, requirements.size
        )));
    }
    if details.memory_type_index >= 32
        || requirements.memory_type_bits & (1u32 << details.memory_type_index) == 0
    {
        return Err(RhiError::InvalidArgument(
            "explicit allocation memory type is incompatible with resource requirements"
                .to_string(),
        ));
    }
    if requirements.alignment > 1 && details.offset % requirements.alignment != 0 {
        return Err(RhiError::InvalidArgument(format!(
            "explicit allocation offset {} is not aligned to resource alignment {}",
            details.offset, requirements.alignment
        )));
    }
    Ok(())
}

fn copy_defrag_allocation_contents(
    allocator: &VmaAllocator,
    src_vma: u64,
    dst_vma: u64,
    size: u64,
) -> bool {
    let Ok(size) = usize::try_from(size) else {
        return false;
    };
    let src = match allocator.map(src_vma) {
        Ok(pointer) if !pointer.is_null() => pointer,
        _ => return false,
    };
    let dst = match allocator.map(dst_vma) {
        Ok(pointer) if !pointer.is_null() => pointer,
        _ => {
            allocator.unmap(src_vma);
            return false;
        }
    };
    // SAFETY: both allocations are host-visible and have at least `size` bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(src, dst, size);
    }
    let flushed = allocator.flush(dst_vma, 0, size as u64).is_ok();
    allocator.unmap(dst_vma);
    allocator.unmap(src_vma);
    flushed
}

fn resolve_mode_to_vk(mode: DepthStencilResolveMode) -> u32 {
    match mode {
        DepthStencilResolveMode::SampleZero => VK_RESOLVE_MODE_SAMPLE_ZERO_BIT,
        DepthStencilResolveMode::Average => VK_RESOLVE_MODE_AVERAGE_BIT,
        DepthStencilResolveMode::Min => VK_RESOLVE_MODE_MIN_BIT,
        DepthStencilResolveMode::Max => VK_RESOLVE_MODE_MAX_BIT,
    }
}

fn buffer_usage_flags(usage: BufferUsage) -> u32 {
    let mut flags = 0u32;
    if usage.contains(BufferUsage::VERTEX) {
        flags |= VK_BUFFER_USAGE_VERTEX_BUFFER_BIT;
    }
    if usage.contains(BufferUsage::INDEX) {
        flags |= VK_BUFFER_USAGE_INDEX_BUFFER_BIT;
    }
    if usage.contains(BufferUsage::UNIFORM) {
        flags |= VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT;
    }
    if usage.contains(BufferUsage::STORAGE) {
        flags |= VK_BUFFER_USAGE_STORAGE_BUFFER_BIT;
    }
    if usage.contains(BufferUsage::INDIRECT) {
        flags |= VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT;
    }
    if usage.contains(BufferUsage::COPY_SRC) {
        flags |= VK_BUFFER_USAGE_TRANSFER_SRC_BIT;
    }
    if usage.contains(BufferUsage::COPY_DST) {
        flags |= VK_BUFFER_USAGE_TRANSFER_DST_BIT;
    }
    if flags == 0 {
        flags = VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT;
    }
    flags
}

impl InstanceInner {
    pub(crate) fn create_vulkan_device(
        self: &Arc<Self>,
        adapter_index: usize,
        _desc: DeviceDesc,
    ) -> Result<Arc<VulkanDevice>, RhiError> {
        let Some(&physical_device) = self.physical_devices.get(adapter_index) else {
            return Err(RhiError::AdapterNotFound {
                index: adapter_index,
                count: self.physical_devices.len(),
            });
        };
        let Some(families) = self.queue_families.get(adapter_index) else {
            return Err(RhiError::AdapterNotFound {
                index: adapter_index,
                count: self.physical_devices.len(),
            });
        };
        let (selected_index, selected_family) = crate::instance::select_queue_family(families)
            .ok_or_else(|| {
                RhiError::BackendInitFailed(
                    "Vulkan physical device exposes no queue family".to_string(),
                )
            })?;
        let queue_family_index = u32::try_from(selected_index).map_err(|_| {
            RhiError::BackendInitFailed("Vulkan queue family index overflows u32".to_string())
        })?;
        let queue_family_flags = selected_family.queue_flags;
        let priority = 1.0f32;
        let queue_info = VkDeviceQueueCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            queue_family_index,
            queue_count: 1,
            p_queue_priorities: &priority,
        };
        let shader_draw_parameters_enabled = self.api_version >= VK_API_VERSION_1_1
            && self
                .shader_draw_parameters_supported
                .get(adapter_index)
                .copied()
                .unwrap_or(false);
        let timeline_semaphores = self.api_version >= VK_API_VERSION_1_2
            && self
                .timeline_semaphore_supported
                .get(adapter_index)
                .copied()
                .unwrap_or(false);
        let host_query_reset = self.api_version >= VK_API_VERSION_1_2
            && self
                .host_query_reset_supported
                .get(adapter_index)
                .copied()
                .unwrap_or(false);
        let bindless_enabled = self.api_version >= VK_API_VERSION_1_2
            && self
                .bindless_supported
                .get(adapter_index)
                .copied()
                .unwrap_or(false);
        let swapchain_supported = self.surface_extensions_enabled
            && self.device_extension_supported(physical_device, c"VK_KHR_swapchain");
        let memory_budget_enabled = self.get_memory_properties2.is_some()
            && self.device_extension_supported(physical_device, c"VK_EXT_memory_budget");
        let present_id_enabled = swapchain_supported
            && self
                .present_id_supported
                .get(adapter_index)
                .copied()
                .unwrap_or(false);
        let present_wait_enabled = present_id_enabled
            && self
                .present_wait_supported
                .get(adapter_index)
                .copied()
                .unwrap_or(false);
        let maintenance_khr = swapchain_supported
            && self.surface_maintenance_khr_enabled
            && self.device_extension_supported(physical_device, c"VK_KHR_swapchain_maintenance1");
        let maintenance_ext = swapchain_supported
            && !maintenance_khr
            && self.surface_maintenance_ext_enabled
            && self.device_extension_supported(physical_device, c"VK_EXT_swapchain_maintenance1");
        let swapchain_maintenance_enabled = swapchain_supported
            && self
                .swapchain_maintenance_supported
                .get(adapter_index)
                .copied()
                .unwrap_or(false)
            && (maintenance_khr || maintenance_ext);
        let mut enabled_extension_names = Vec::new();
        if swapchain_supported {
            enabled_extension_names.push(c"VK_KHR_swapchain".as_ptr());
        }
        if memory_budget_enabled {
            enabled_extension_names.push(c"VK_EXT_memory_budget".as_ptr());
        }
        if present_id_enabled {
            enabled_extension_names.push(c"VK_KHR_present_id".as_ptr());
        }
        if present_wait_enabled {
            enabled_extension_names.push(c"VK_KHR_present_wait".as_ptr());
        }
        if swapchain_maintenance_enabled {
            enabled_extension_names.push(if maintenance_khr {
                c"VK_KHR_swapchain_maintenance1".as_ptr()
            } else {
                c"VK_EXT_swapchain_maintenance1".as_ptr()
            });
        }
        let mut present_id_features = VkPhysicalDevicePresentIdFeaturesKHR {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_ID_FEATURES_KHR,
            p_next: std::ptr::null_mut(),
            present_id: u32::from(present_id_enabled),
        };
        let mut present_wait_features = VkPhysicalDevicePresentWaitFeaturesKHR {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_WAIT_FEATURES_KHR,
            p_next: std::ptr::null_mut(),
            present_wait: u32::from(present_wait_enabled),
        };
        let mut maintenance_features = VkPhysicalDeviceSwapchainMaintenance1FeaturesKHR {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SWAPCHAIN_MAINTENANCE_1_FEATURES_KHR,
            p_next: std::ptr::null_mut(),
            swapchain_maintenance_1: u32::from(swapchain_maintenance_enabled),
        };
        let mut extension_chain: *mut c_void = std::ptr::null_mut();
        if swapchain_maintenance_enabled {
            maintenance_features.p_next = extension_chain;
            extension_chain = (&mut maintenance_features
                as *mut VkPhysicalDeviceSwapchainMaintenance1FeaturesKHR)
                .cast();
        }
        if present_wait_enabled {
            present_wait_features.p_next = extension_chain;
            extension_chain =
                (&mut present_wait_features as *mut VkPhysicalDevicePresentWaitFeaturesKHR).cast();
        }
        if present_id_enabled {
            present_id_features.p_next = extension_chain;
            extension_chain =
                (&mut present_id_features as *mut VkPhysicalDevicePresentIdFeaturesKHR).cast();
        }
        let mut features12 = VkPhysicalDeviceVulkan12Features {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES,
            host_query_reset: u32::from(host_query_reset),
            timeline_semaphore: u32::from(timeline_semaphores),
            descriptor_indexing: u32::from(bindless_enabled),
            shader_uniform_buffer_array_non_uniform_indexing: u32::from(bindless_enabled),
            shader_sampled_image_array_non_uniform_indexing: u32::from(bindless_enabled),
            shader_storage_buffer_array_non_uniform_indexing: u32::from(bindless_enabled),
            shader_storage_image_array_non_uniform_indexing: u32::from(bindless_enabled),
            descriptor_binding_partially_bound: u32::from(bindless_enabled),
            runtime_descriptor_array: u32::from(bindless_enabled),
            ..Default::default()
        };
        let mut features_chain: *mut c_void = extension_chain;
        if timeline_semaphores || host_query_reset || bindless_enabled {
            features12.p_next = features_chain;
            features_chain = (&mut features12 as *mut VkPhysicalDeviceVulkan12Features).cast();
        }
        let mut features11 = VkPhysicalDeviceVulkan11Features {
            s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES,
            shader_draw_parameters: u32::from(shader_draw_parameters_enabled),
            ..Default::default()
        };
        if shader_draw_parameters_enabled {
            features11.p_next = features_chain;
            features_chain = (&mut features11 as *mut VkPhysicalDeviceVulkan11Features).cast();
        }
        let enabled_features = self
            .physical_features
            .get(adapter_index)
            .copied()
            .unwrap_or_default();
        let create_info = VkDeviceCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
            p_next: features_chain.cast_const(),
            flags: 0,
            queue_create_info_count: 1,
            p_queue_create_infos: &queue_info,
            enabled_layer_count: 0,
            pp_enabled_layer_names: std::ptr::null(),
            enabled_extension_count: enabled_extension_names.len() as u32,
            pp_enabled_extension_names: if enabled_extension_names.is_empty() {
                std::ptr::null()
            } else {
                enabled_extension_names.as_ptr()
            },
            p_enabled_features: (&raw const enabled_features).cast(),
        };
        let mut raw_device: VkDevice = std::ptr::null_mut();
        // SAFETY: physical device is valid, descriptor pointers reference live
        // locals, and the output handle pointer is valid.
        let result = unsafe {
            (self.create_device)(
                physical_device,
                &create_info,
                std::ptr::null(),
                &mut raw_device,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateDevice failed with VkResult {result}"
            )));
        }
        struct DeviceFunctions {
            destroy_device: PFN_vkDestroyDevice,
            get_device_queue: PFN_vkGetDeviceQueue,
            create_buffer: PFN_vkCreateBuffer,
            destroy_buffer: PFN_vkDestroyBuffer,
            get_buffer_memory_requirements: PFN_vkGetBufferMemoryRequirements,
            create_image: PFN_vkCreateImage,
            destroy_image: PFN_vkDestroyImage,
            get_image_memory_requirements: PFN_vkGetImageMemoryRequirements,
            create_image_view: PFN_vkCreateImageView,
            destroy_image_view: PFN_vkDestroyImageView,
            create_sampler: PFN_vkCreateSampler,
            destroy_sampler: PFN_vkDestroySampler,
            create_command_pool: PFN_vkCreateCommandPool,
            destroy_command_pool: PFN_vkDestroyCommandPool,
            reset_command_pool: PFN_vkResetCommandPool,
            allocate_command_buffers: PFN_vkAllocateCommandBuffers,
            free_command_buffers: PFN_vkFreeCommandBuffers,
            begin_command_buffer: PFN_vkBeginCommandBuffer,
            end_command_buffer: PFN_vkEndCommandBuffer,
            create_fence: PFN_vkCreateFence,
            destroy_fence: PFN_vkDestroyFence,
            reset_fences: PFN_vkResetFences,
            wait_for_fences: PFN_vkWaitForFences,
            get_fence_status: PFN_vkGetFenceStatus,
            create_semaphore: PFN_vkCreateSemaphore,
            destroy_semaphore: PFN_vkDestroySemaphore,
            get_semaphore_counter_value: Option<PFN_vkGetSemaphoreCounterValue>,
            wait_semaphores: Option<PFN_vkWaitSemaphores>,
            queue_submit: PFN_vkQueueSubmit,
            device_wait_idle: PFN_vkDeviceWaitIdle,
            cmd_pipeline_barrier: PFN_vkCmdPipelineBarrier,
            create_render_pass: PFN_vkCreateRenderPass,
            create_render_pass2: Option<PFN_vkCreateRenderPass2>,
            destroy_render_pass: PFN_vkDestroyRenderPass,
            create_framebuffer: PFN_vkCreateFramebuffer,
            destroy_framebuffer: PFN_vkDestroyFramebuffer,
            cmd_begin_render_pass: PFN_vkCmdBeginRenderPass,
            cmd_end_render_pass: PFN_vkCmdEndRenderPass,
            cmd_next_subpass: PFN_vkCmdNextSubpass,
            cmd_copy_buffer: PFN_vkCmdCopyBuffer,
            cmd_fill_buffer: PFN_vkCmdFillBuffer,
            cmd_copy_buffer_to_image: PFN_vkCmdCopyBufferToImage,
            cmd_copy_image_to_buffer: PFN_vkCmdCopyImageToBuffer,
            cmd_copy_image: PFN_vkCmdCopyImage,
            cmd_resolve_image: PFN_vkCmdResolveImage,
            cmd_clear_color_image: PFN_vkCmdClearColorImage,
            cmd_clear_depth_stencil_image: PFN_vkCmdClearDepthStencilImage,
            create_shader_module: PFN_vkCreateShaderModule,
            destroy_shader_module: PFN_vkDestroyShaderModule,
            create_descriptor_set_layout: PFN_vkCreateDescriptorSetLayout,
            destroy_descriptor_set_layout: PFN_vkDestroyDescriptorSetLayout,
            create_pipeline_layout: PFN_vkCreatePipelineLayout,
            destroy_pipeline_layout: PFN_vkDestroyPipelineLayout,
            create_descriptor_pool: PFN_vkCreateDescriptorPool,
            destroy_descriptor_pool: PFN_vkDestroyDescriptorPool,
            allocate_descriptor_sets: PFN_vkAllocateDescriptorSets,
            update_descriptor_sets: PFN_vkUpdateDescriptorSets,
            create_graphics_pipelines: PFN_vkCreateGraphicsPipelines,
            create_compute_pipelines: PFN_vkCreateComputePipelines,
            destroy_pipeline: PFN_vkDestroyPipeline,
            cmd_bind_pipeline: PFN_vkCmdBindPipeline,
            cmd_bind_descriptor_sets: PFN_vkCmdBindDescriptorSets,
            cmd_push_constants: PFN_vkCmdPushConstants,
            cmd_bind_vertex_buffers: PFN_vkCmdBindVertexBuffers,
            cmd_bind_index_buffer: PFN_vkCmdBindIndexBuffer,
            cmd_set_viewport: PFN_vkCmdSetViewport,
            cmd_set_scissor: PFN_vkCmdSetScissor,
            cmd_draw: PFN_vkCmdDraw,
            cmd_draw_indexed: PFN_vkCmdDrawIndexed,
            cmd_draw_indirect: PFN_vkCmdDrawIndirect,
            cmd_draw_indexed_indirect: PFN_vkCmdDrawIndexedIndirect,
            cmd_dispatch: PFN_vkCmdDispatch,
            cmd_dispatch_indirect: PFN_vkCmdDispatchIndirect,
            create_query_pool: PFN_vkCreateQueryPool,
            destroy_query_pool: PFN_vkDestroyQueryPool,
            reset_query_pool: Option<PFN_vkResetQueryPool>,
            get_query_pool_results: PFN_vkGetQueryPoolResults,
            cmd_write_timestamp: PFN_vkCmdWriteTimestamp,
            cmd_begin_query: PFN_vkCmdBeginQuery,
            cmd_end_query: PFN_vkCmdEndQuery,
            cmd_begin_debug_utils_label: Option<PFN_vkCmdBeginDebugUtilsLabelEXT>,
            cmd_insert_debug_utils_label: Option<PFN_vkCmdInsertDebugUtilsLabelEXT>,
            cmd_end_debug_utils_label: Option<PFN_vkCmdEndDebugUtilsLabelEXT>,
            create_pipeline_cache: PFN_vkCreatePipelineCache,
            destroy_pipeline_cache: PFN_vkDestroyPipelineCache,
            get_pipeline_cache_data: PFN_vkGetPipelineCacheData,
            merge_pipeline_caches: PFN_vkMergePipelineCaches,
            wait_for_present: Option<PFN_vkWaitForPresentKHR>,
        }
        let functions = (|| -> Result<DeviceFunctions, RhiError> {
            Ok(DeviceFunctions {
                destroy_device: device_function::<PFN_vkDestroyDevice>(
                    self,
                    raw_device,
                    c"vkDestroyDevice",
                )?,
                get_device_queue: device_function::<PFN_vkGetDeviceQueue>(
                    self,
                    raw_device,
                    c"vkGetDeviceQueue",
                )?,
                create_buffer: device_function::<PFN_vkCreateBuffer>(
                    self,
                    raw_device,
                    c"vkCreateBuffer",
                )?,
                destroy_buffer: device_function::<PFN_vkDestroyBuffer>(
                    self,
                    raw_device,
                    c"vkDestroyBuffer",
                )?,
                get_buffer_memory_requirements: device_function::<PFN_vkGetBufferMemoryRequirements>(
                    self,
                    raw_device,
                    c"vkGetBufferMemoryRequirements",
                )?,
                create_image: device_function::<PFN_vkCreateImage>(
                    self,
                    raw_device,
                    c"vkCreateImage",
                )?,
                destroy_image: device_function::<PFN_vkDestroyImage>(
                    self,
                    raw_device,
                    c"vkDestroyImage",
                )?,
                get_image_memory_requirements: device_function::<PFN_vkGetImageMemoryRequirements>(
                    self,
                    raw_device,
                    c"vkGetImageMemoryRequirements",
                )?,
                create_image_view: device_function::<PFN_vkCreateImageView>(
                    self,
                    raw_device,
                    c"vkCreateImageView",
                )?,
                destroy_image_view: device_function::<PFN_vkDestroyImageView>(
                    self,
                    raw_device,
                    c"vkDestroyImageView",
                )?,
                create_sampler: device_function::<PFN_vkCreateSampler>(
                    self,
                    raw_device,
                    c"vkCreateSampler",
                )?,
                destroy_sampler: device_function::<PFN_vkDestroySampler>(
                    self,
                    raw_device,
                    c"vkDestroySampler",
                )?,
                create_command_pool: device_function::<PFN_vkCreateCommandPool>(
                    self,
                    raw_device,
                    c"vkCreateCommandPool",
                )?,
                destroy_command_pool: device_function::<PFN_vkDestroyCommandPool>(
                    self,
                    raw_device,
                    c"vkDestroyCommandPool",
                )?,
                reset_command_pool: device_function::<PFN_vkResetCommandPool>(
                    self,
                    raw_device,
                    c"vkResetCommandPool",
                )?,
                allocate_command_buffers: device_function::<PFN_vkAllocateCommandBuffers>(
                    self,
                    raw_device,
                    c"vkAllocateCommandBuffers",
                )?,
                free_command_buffers: device_function::<PFN_vkFreeCommandBuffers>(
                    self,
                    raw_device,
                    c"vkFreeCommandBuffers",
                )?,
                begin_command_buffer: device_function::<PFN_vkBeginCommandBuffer>(
                    self,
                    raw_device,
                    c"vkBeginCommandBuffer",
                )?,
                end_command_buffer: device_function::<PFN_vkEndCommandBuffer>(
                    self,
                    raw_device,
                    c"vkEndCommandBuffer",
                )?,
                create_fence: device_function::<PFN_vkCreateFence>(
                    self,
                    raw_device,
                    c"vkCreateFence",
                )?,
                destroy_fence: device_function::<PFN_vkDestroyFence>(
                    self,
                    raw_device,
                    c"vkDestroyFence",
                )?,
                reset_fences: device_function::<PFN_vkResetFences>(
                    self,
                    raw_device,
                    c"vkResetFences",
                )?,
                wait_for_fences: device_function::<PFN_vkWaitForFences>(
                    self,
                    raw_device,
                    c"vkWaitForFences",
                )?,
                get_fence_status: device_function::<PFN_vkGetFenceStatus>(
                    self,
                    raw_device,
                    c"vkGetFenceStatus",
                )?,
                create_semaphore: device_function::<PFN_vkCreateSemaphore>(
                    self,
                    raw_device,
                    c"vkCreateSemaphore",
                )?,
                destroy_semaphore: device_function::<PFN_vkDestroySemaphore>(
                    self,
                    raw_device,
                    c"vkDestroySemaphore",
                )?,
                get_semaphore_counter_value: device_function::<PFN_vkGetSemaphoreCounterValue>(
                    self,
                    raw_device,
                    c"vkGetSemaphoreCounterValue",
                )
                .ok(),
                wait_semaphores: device_function::<PFN_vkWaitSemaphores>(
                    self,
                    raw_device,
                    c"vkWaitSemaphores",
                )
                .ok(),
                queue_submit: device_function::<PFN_vkQueueSubmit>(
                    self,
                    raw_device,
                    c"vkQueueSubmit",
                )?,
                device_wait_idle: device_function::<PFN_vkDeviceWaitIdle>(
                    self,
                    raw_device,
                    c"vkDeviceWaitIdle",
                )?,
                cmd_pipeline_barrier: device_function::<PFN_vkCmdPipelineBarrier>(
                    self,
                    raw_device,
                    c"vkCmdPipelineBarrier",
                )?,
                create_render_pass: device_function::<PFN_vkCreateRenderPass>(
                    self,
                    raw_device,
                    c"vkCreateRenderPass",
                )?,
                create_render_pass2: if self.api_version >= VK_API_VERSION_1_2 {
                    device_function::<PFN_vkCreateRenderPass2>(
                        self,
                        raw_device,
                        c"vkCreateRenderPass2",
                    )
                    .ok()
                } else {
                    None
                },
                destroy_render_pass: device_function::<PFN_vkDestroyRenderPass>(
                    self,
                    raw_device,
                    c"vkDestroyRenderPass",
                )?,
                create_framebuffer: device_function::<PFN_vkCreateFramebuffer>(
                    self,
                    raw_device,
                    c"vkCreateFramebuffer",
                )?,
                destroy_framebuffer: device_function::<PFN_vkDestroyFramebuffer>(
                    self,
                    raw_device,
                    c"vkDestroyFramebuffer",
                )?,
                cmd_begin_render_pass: device_function::<PFN_vkCmdBeginRenderPass>(
                    self,
                    raw_device,
                    c"vkCmdBeginRenderPass",
                )?,
                cmd_end_render_pass: device_function::<PFN_vkCmdEndRenderPass>(
                    self,
                    raw_device,
                    c"vkCmdEndRenderPass",
                )?,
                cmd_next_subpass: device_function::<PFN_vkCmdNextSubpass>(
                    self,
                    raw_device,
                    c"vkCmdNextSubpass",
                )?,
                cmd_copy_buffer: device_function::<PFN_vkCmdCopyBuffer>(
                    self,
                    raw_device,
                    c"vkCmdCopyBuffer",
                )?,
                cmd_fill_buffer: device_function::<PFN_vkCmdFillBuffer>(
                    self,
                    raw_device,
                    c"vkCmdFillBuffer",
                )?,
                cmd_copy_buffer_to_image: device_function::<PFN_vkCmdCopyBufferToImage>(
                    self,
                    raw_device,
                    c"vkCmdCopyBufferToImage",
                )?,
                cmd_copy_image_to_buffer: device_function::<PFN_vkCmdCopyImageToBuffer>(
                    self,
                    raw_device,
                    c"vkCmdCopyImageToBuffer",
                )?,
                cmd_copy_image: device_function::<PFN_vkCmdCopyImage>(
                    self,
                    raw_device,
                    c"vkCmdCopyImage",
                )?,
                cmd_resolve_image: device_function::<PFN_vkCmdResolveImage>(
                    self,
                    raw_device,
                    c"vkCmdResolveImage",
                )?,
                cmd_clear_color_image: device_function::<PFN_vkCmdClearColorImage>(
                    self,
                    raw_device,
                    c"vkCmdClearColorImage",
                )?,
                cmd_clear_depth_stencil_image: device_function::<PFN_vkCmdClearDepthStencilImage>(
                    self,
                    raw_device,
                    c"vkCmdClearDepthStencilImage",
                )?,
                create_shader_module: device_function::<PFN_vkCreateShaderModule>(
                    self,
                    raw_device,
                    c"vkCreateShaderModule",
                )?,
                destroy_shader_module: device_function::<PFN_vkDestroyShaderModule>(
                    self,
                    raw_device,
                    c"vkDestroyShaderModule",
                )?,
                create_descriptor_set_layout: device_function::<PFN_vkCreateDescriptorSetLayout>(
                    self,
                    raw_device,
                    c"vkCreateDescriptorSetLayout",
                )?,
                destroy_descriptor_set_layout: device_function::<PFN_vkDestroyDescriptorSetLayout>(
                    self,
                    raw_device,
                    c"vkDestroyDescriptorSetLayout",
                )?,
                create_pipeline_layout: device_function::<PFN_vkCreatePipelineLayout>(
                    self,
                    raw_device,
                    c"vkCreatePipelineLayout",
                )?,
                destroy_pipeline_layout: device_function::<PFN_vkDestroyPipelineLayout>(
                    self,
                    raw_device,
                    c"vkDestroyPipelineLayout",
                )?,
                create_descriptor_pool: device_function::<PFN_vkCreateDescriptorPool>(
                    self,
                    raw_device,
                    c"vkCreateDescriptorPool",
                )?,
                destroy_descriptor_pool: device_function::<PFN_vkDestroyDescriptorPool>(
                    self,
                    raw_device,
                    c"vkDestroyDescriptorPool",
                )?,
                allocate_descriptor_sets: device_function::<PFN_vkAllocateDescriptorSets>(
                    self,
                    raw_device,
                    c"vkAllocateDescriptorSets",
                )?,
                update_descriptor_sets: device_function::<PFN_vkUpdateDescriptorSets>(
                    self,
                    raw_device,
                    c"vkUpdateDescriptorSets",
                )?,
                create_graphics_pipelines: device_function::<PFN_vkCreateGraphicsPipelines>(
                    self,
                    raw_device,
                    c"vkCreateGraphicsPipelines",
                )?,
                create_compute_pipelines: device_function::<PFN_vkCreateComputePipelines>(
                    self,
                    raw_device,
                    c"vkCreateComputePipelines",
                )?,
                destroy_pipeline: device_function::<PFN_vkDestroyPipeline>(
                    self,
                    raw_device,
                    c"vkDestroyPipeline",
                )?,
                cmd_bind_pipeline: device_function::<PFN_vkCmdBindPipeline>(
                    self,
                    raw_device,
                    c"vkCmdBindPipeline",
                )?,
                cmd_bind_descriptor_sets: device_function::<PFN_vkCmdBindDescriptorSets>(
                    self,
                    raw_device,
                    c"vkCmdBindDescriptorSets",
                )?,
                cmd_push_constants: device_function::<PFN_vkCmdPushConstants>(
                    self,
                    raw_device,
                    c"vkCmdPushConstants",
                )?,
                cmd_bind_vertex_buffers: device_function::<PFN_vkCmdBindVertexBuffers>(
                    self,
                    raw_device,
                    c"vkCmdBindVertexBuffers",
                )?,
                cmd_bind_index_buffer: device_function::<PFN_vkCmdBindIndexBuffer>(
                    self,
                    raw_device,
                    c"vkCmdBindIndexBuffer",
                )?,
                cmd_set_viewport: device_function::<PFN_vkCmdSetViewport>(
                    self,
                    raw_device,
                    c"vkCmdSetViewport",
                )?,
                cmd_set_scissor: device_function::<PFN_vkCmdSetScissor>(
                    self,
                    raw_device,
                    c"vkCmdSetScissor",
                )?,
                cmd_draw: device_function::<PFN_vkCmdDraw>(self, raw_device, c"vkCmdDraw")?,
                cmd_draw_indexed: device_function::<PFN_vkCmdDrawIndexed>(
                    self,
                    raw_device,
                    c"vkCmdDrawIndexed",
                )?,
                cmd_draw_indirect: device_function::<PFN_vkCmdDrawIndirect>(
                    self,
                    raw_device,
                    c"vkCmdDrawIndirect",
                )?,
                cmd_draw_indexed_indirect: device_function::<PFN_vkCmdDrawIndexedIndirect>(
                    self,
                    raw_device,
                    c"vkCmdDrawIndexedIndirect",
                )?,
                cmd_dispatch: device_function::<PFN_vkCmdDispatch>(
                    self,
                    raw_device,
                    c"vkCmdDispatch",
                )?,
                cmd_dispatch_indirect: device_function::<PFN_vkCmdDispatchIndirect>(
                    self,
                    raw_device,
                    c"vkCmdDispatchIndirect",
                )?,
                create_query_pool: device_function::<PFN_vkCreateQueryPool>(
                    self,
                    raw_device,
                    c"vkCreateQueryPool",
                )?,
                destroy_query_pool: device_function::<PFN_vkDestroyQueryPool>(
                    self,
                    raw_device,
                    c"vkDestroyQueryPool",
                )?,
                reset_query_pool: device_function::<PFN_vkResetQueryPool>(
                    self,
                    raw_device,
                    c"vkResetQueryPool",
                )
                .ok(),
                get_query_pool_results: device_function::<PFN_vkGetQueryPoolResults>(
                    self,
                    raw_device,
                    c"vkGetQueryPoolResults",
                )?,
                cmd_write_timestamp: device_function::<PFN_vkCmdWriteTimestamp>(
                    self,
                    raw_device,
                    c"vkCmdWriteTimestamp",
                )?,
                cmd_begin_query: device_function::<PFN_vkCmdBeginQuery>(
                    self,
                    raw_device,
                    c"vkCmdBeginQuery",
                )?,
                cmd_end_query: device_function::<PFN_vkCmdEndQuery>(
                    self,
                    raw_device,
                    c"vkCmdEndQuery",
                )?,
                cmd_begin_debug_utils_label: device_function::<PFN_vkCmdBeginDebugUtilsLabelEXT>(
                    self,
                    raw_device,
                    c"vkCmdBeginDebugUtilsLabelEXT",
                )
                .ok(),
                cmd_insert_debug_utils_label: device_function::<PFN_vkCmdInsertDebugUtilsLabelEXT>(
                    self,
                    raw_device,
                    c"vkCmdInsertDebugUtilsLabelEXT",
                )
                .ok(),
                cmd_end_debug_utils_label: device_function::<PFN_vkCmdEndDebugUtilsLabelEXT>(
                    self,
                    raw_device,
                    c"vkCmdEndDebugUtilsLabelEXT",
                )
                .ok(),
                create_pipeline_cache: device_function::<PFN_vkCreatePipelineCache>(
                    self,
                    raw_device,
                    c"vkCreatePipelineCache",
                )?,
                destroy_pipeline_cache: device_function::<PFN_vkDestroyPipelineCache>(
                    self,
                    raw_device,
                    c"vkDestroyPipelineCache",
                )?,
                get_pipeline_cache_data: device_function::<PFN_vkGetPipelineCacheData>(
                    self,
                    raw_device,
                    c"vkGetPipelineCacheData",
                )?,
                merge_pipeline_caches: device_function::<PFN_vkMergePipelineCaches>(
                    self,
                    raw_device,
                    c"vkMergePipelineCaches",
                )?,
                wait_for_present: if present_wait_enabled {
                    device_function::<PFN_vkWaitForPresentKHR>(
                        self,
                        raw_device,
                        c"vkWaitForPresentKHR",
                    )
                    .ok()
                } else {
                    None
                },
            })
        })();
        let functions = match functions {
            Ok(functions) => functions,
            Err(error) => {
                if let Ok(destroy) =
                    device_function::<PFN_vkDestroyDevice>(self, raw_device, c"vkDestroyDevice")
                {
                    // SAFETY: `raw_device` was just created and not published.
                    unsafe { destroy(raw_device, std::ptr::null()) };
                }
                return Err(error);
            }
        };
        let swapchain_functions = if swapchain_supported {
            let loaded = (|| -> Result<_, RhiError> {
                Ok((
                    Some(device_function::<PFN_vkCreateSwapchainKHR>(
                        self,
                        raw_device,
                        c"vkCreateSwapchainKHR",
                    )?),
                    Some(device_function::<PFN_vkDestroySwapchainKHR>(
                        self,
                        raw_device,
                        c"vkDestroySwapchainKHR",
                    )?),
                    Some(device_function::<PFN_vkGetSwapchainImagesKHR>(
                        self,
                        raw_device,
                        c"vkGetSwapchainImagesKHR",
                    )?),
                    Some(device_function::<PFN_vkAcquireNextImageKHR>(
                        self,
                        raw_device,
                        c"vkAcquireNextImageKHR",
                    )?),
                    Some(device_function::<PFN_vkQueuePresentKHR>(
                        self,
                        raw_device,
                        c"vkQueuePresentKHR",
                    )?),
                    Some(device_function::<PFN_vkQueueWaitIdle>(
                        self,
                        raw_device,
                        c"vkQueueWaitIdle",
                    )?),
                ))
            })();
            match loaded {
                Ok(functions) => functions,
                Err(error) => {
                    if let Ok(destroy) =
                        device_function::<PFN_vkDestroyDevice>(self, raw_device, c"vkDestroyDevice")
                    {
                        // SAFETY: `raw_device` was just created and not published.
                        unsafe { destroy(raw_device, std::ptr::null()) };
                    }
                    return Err(error);
                }
            }
        } else {
            (None, None, None, None, None, None)
        };
        let non_coherent_atom_size = self
            .physical_properties
            .get(adapter_index)
            .map(|properties| properties.limits.nonCoherentAtomSize.max(1))
            .unwrap_or(64);
        let vma_allocator = match VmaAllocator::new(
            self.raw as usize as u64,
            physical_device as usize as u64,
            raw_device as usize as u64,
            self.loader.get_instance_proc_addr() as usize as u64,
            self.get_device_proc_addr as usize as u64,
            self.api_version,
            memory_budget_enabled,
        ) {
            Ok(allocator) => Some(allocator),
            Err(error) => {
                // SAFETY: the device was just created and is not published.
                unsafe { (functions.destroy_device)(raw_device, std::ptr::null()) };
                return Err(RhiError::BackendInitFailed(format!(
                    "VMA allocator creation failed: {error}"
                )));
            }
        };
        Ok(Arc::new(VulkanDevice {
            inner: Arc::clone(self),
            adapter_index,
            physical_device,
            raw_device,
            queue_family_index,
            queue_family_flags,
            core_features: enabled_features,
            vma_allocator,
            destroy_device: functions.destroy_device,
            get_device_queue: functions.get_device_queue,
            create_buffer: functions.create_buffer,
            destroy_buffer_fn: functions.destroy_buffer,
            get_buffer_memory_requirements: functions.get_buffer_memory_requirements,
            non_coherent_atom_size,
            create_image: functions.create_image,
            destroy_image_fn: functions.destroy_image,
            get_image_memory_requirements: functions.get_image_memory_requirements,
            create_image_view: functions.create_image_view,
            destroy_image_view_fn: functions.destroy_image_view,
            create_sampler_fn: functions.create_sampler,
            destroy_sampler_fn: functions.destroy_sampler,
            create_command_pool_fn: functions.create_command_pool,
            destroy_command_pool_fn: functions.destroy_command_pool,
            reset_command_pool_fn: functions.reset_command_pool,
            allocate_command_buffers: functions.allocate_command_buffers,
            free_command_buffers: functions.free_command_buffers,
            begin_command_buffer: functions.begin_command_buffer,
            end_command_buffer: functions.end_command_buffer,
            create_fence_fn: functions.create_fence,
            destroy_fence_fn: functions.destroy_fence,
            reset_fences_fn: functions.reset_fences,
            wait_for_fences_fn: functions.wait_for_fences,
            get_fence_status_fn: functions.get_fence_status,
            create_semaphore_fn: functions.create_semaphore,
            destroy_semaphore_fn: functions.destroy_semaphore,
            get_semaphore_counter_value_fn: functions.get_semaphore_counter_value,
            wait_semaphores_fn: functions.wait_semaphores,
            queue_submit_fn: functions.queue_submit,
            device_wait_idle_fn: functions.device_wait_idle,
            cmd_pipeline_barrier_fn: functions.cmd_pipeline_barrier,
            create_render_pass_fn: functions.create_render_pass,
            create_render_pass2_fn: functions.create_render_pass2,
            destroy_render_pass_fn: functions.destroy_render_pass,
            create_framebuffer_fn: functions.create_framebuffer,
            destroy_framebuffer_fn: functions.destroy_framebuffer,
            cmd_begin_render_pass_fn: functions.cmd_begin_render_pass,
            cmd_end_render_pass_fn: functions.cmd_end_render_pass,
            cmd_next_subpass_fn: functions.cmd_next_subpass,
            cmd_copy_buffer_fn: functions.cmd_copy_buffer,
            cmd_fill_buffer_fn: functions.cmd_fill_buffer,
            cmd_copy_buffer_to_image_fn: functions.cmd_copy_buffer_to_image,
            cmd_copy_image_to_buffer_fn: functions.cmd_copy_image_to_buffer,
            cmd_copy_image_fn: functions.cmd_copy_image,
            cmd_resolve_image_fn: functions.cmd_resolve_image,
            cmd_clear_color_image_fn: functions.cmd_clear_color_image,
            cmd_clear_depth_stencil_image_fn: functions.cmd_clear_depth_stencil_image,
            create_shader_module_fn: functions.create_shader_module,
            destroy_shader_module_fn: functions.destroy_shader_module,
            create_descriptor_set_layout_fn: functions.create_descriptor_set_layout,
            destroy_descriptor_set_layout_fn: functions.destroy_descriptor_set_layout,
            create_pipeline_layout_fn: functions.create_pipeline_layout,
            destroy_pipeline_layout_fn: functions.destroy_pipeline_layout,
            create_descriptor_pool_fn: functions.create_descriptor_pool,
            destroy_descriptor_pool_fn: functions.destroy_descriptor_pool,
            allocate_descriptor_sets_fn: functions.allocate_descriptor_sets,
            update_descriptor_sets_fn: functions.update_descriptor_sets,
            create_graphics_pipelines_fn: functions.create_graphics_pipelines,
            create_compute_pipelines_fn: functions.create_compute_pipelines,
            destroy_pipeline_fn: functions.destroy_pipeline,
            cmd_bind_pipeline_fn: functions.cmd_bind_pipeline,
            cmd_bind_descriptor_sets_fn: functions.cmd_bind_descriptor_sets,
            cmd_push_constants_fn: functions.cmd_push_constants,
            cmd_bind_vertex_buffers_fn: functions.cmd_bind_vertex_buffers,
            cmd_bind_index_buffer_fn: functions.cmd_bind_index_buffer,
            cmd_set_viewport_fn: functions.cmd_set_viewport,
            cmd_set_scissor_fn: functions.cmd_set_scissor,
            cmd_draw_fn: functions.cmd_draw,
            cmd_draw_indexed_fn: functions.cmd_draw_indexed,
            cmd_draw_indirect_fn: functions.cmd_draw_indirect,
            cmd_draw_indexed_indirect_fn: functions.cmd_draw_indexed_indirect,
            cmd_dispatch_fn: functions.cmd_dispatch,
            cmd_dispatch_indirect_fn: functions.cmd_dispatch_indirect,
            create_query_pool_fn: functions.create_query_pool,
            destroy_query_pool_fn: functions.destroy_query_pool,
            reset_query_pool_fn: functions.reset_query_pool,
            get_query_pool_results_fn: functions.get_query_pool_results,
            cmd_write_timestamp_fn: functions.cmd_write_timestamp,
            cmd_begin_query_fn: functions.cmd_begin_query,
            cmd_end_query_fn: functions.cmd_end_query,
            cmd_begin_debug_utils_label_fn: functions.cmd_begin_debug_utils_label,
            cmd_insert_debug_utils_label_fn: functions.cmd_insert_debug_utils_label,
            cmd_end_debug_utils_label_fn: functions.cmd_end_debug_utils_label,
            create_pipeline_cache_fn: functions.create_pipeline_cache,
            destroy_pipeline_cache_fn: functions.destroy_pipeline_cache,
            get_pipeline_cache_data_fn: functions.get_pipeline_cache_data,
            merge_pipeline_caches_fn: functions.merge_pipeline_caches,
            present_id_enabled,
            present_wait_enabled,
            swapchain_maintenance_enabled,
            wait_for_present_fn: functions.wait_for_present,
            create_swapchain_fn: swapchain_functions.0,
            destroy_swapchain_fn: swapchain_functions.1,
            get_swapchain_images_fn: swapchain_functions.2,
            acquire_next_image_fn: swapchain_functions.3,
            queue_present_fn: swapchain_functions.4,
            queue_wait_idle_fn: swapchain_functions.5,
            swapchain_supported,
            memory_budget_enabled,
            bindless_enabled,
            get_memory_properties2_fn: self.get_memory_properties2,
            timeline_semaphores,
            host_query_reset,
            queues: Mutex::new(FastHashMap::default()),
            allocations: Mutex::new(FastHashMap::default()),
            buffers: Mutex::new(FastHashMap::default()),
            images: Mutex::new(FastHashMap::default()),
            image_views: Mutex::new(FastHashMap::default()),
            samplers: Mutex::new(FastHashMap::default()),
            command_pools: Mutex::new(FastHashMap::default()),
            command_lists: Mutex::new(FastHashMap::default()),
            fences: Mutex::new(FastHashMap::default()),
            query_pools: Mutex::new(FastHashMap::default()),
            pipeline_caches: Mutex::new(FastHashMap::default()),
            render_passes: Mutex::new(FastHashMap::default()),
            framebuffers: Mutex::new(FastHashMap::default()),
            surfaces: Mutex::new(FastHashMap::default()),
            swapchains: Mutex::new(FastHashMap::default()),
            shader_modules: Mutex::new(FastHashMap::default()),
            binding_layouts: Mutex::new(FastHashMap::default()),
            pipeline_layouts: Mutex::new(FastHashMap::default()),
            binding_sets: Mutex::new(FastHashMap::default()),
            graphics_pipelines: Mutex::new(FastHashMap::default()),
            compute_pipelines: Mutex::new(FastHashMap::default()),
        }))
    }
}

impl VulkanDevice {
    fn has_core_feature(&self, index: usize) -> bool {
        self.core_features.raw[index] != 0
    }

    fn vma_allocator(&self) -> Result<&VmaAllocator, RhiError> {
        self.vma_allocator
            .as_ref()
            .ok_or_else(|| RhiError::BackendInitFailed("VMA allocator is unavailable".to_string()))
    }

    fn flush_or_invalidate_buffer_range(
        &self,
        handle: BufferHandle,
        offset: u64,
        size: u64,
        flush: bool,
    ) -> Result<(), RhiError> {
        let allocator = self.vma_allocator()?;
        let buffers = self.buffers.lock();
        let buffer = buffers
            .get(&handle)
            .ok_or(RhiError::InvalidHandle("buffer"))?;
        if !buffer.mapped {
            return Err(RhiError::InvalidArgument(
                "buffer is not mapped".to_string(),
            ));
        }
        let (range_offset, range_size) =
            self.mapped_memory_range(offset, size, buffer.allocation_size)?;
        let allocation = buffer.allocation.handle;
        let result = if flush {
            allocator.flush(allocation, range_offset, range_size)
        } else {
            allocator.invalidate(allocation, range_offset, range_size)
        };
        result.map_err(|error| {
            RhiError::BackendInitFailed(format!(
                "VMA {} allocation failed: {error}",
                if flush { "flush" } else { "invalidate" }
            ))
        })
    }

    fn submit_defrag_buffer_copies(&self, copies: &[DefragGpuCopy]) -> Result<(), RhiError> {
        if copies.is_empty() {
            return Ok(());
        }
        let mut raw_queue: VkQueue = std::ptr::null_mut();
        // SAFETY: device is valid and queue_family_index belongs to it.
        unsafe {
            (self.get_device_queue)(self.raw_device, self.queue_family_index, 0, &mut raw_queue);
        }
        if raw_queue.is_null() {
            return Err(RhiError::BackendInitFailed(
                "vkGetDeviceQueue returned a null queue for defragmentation".to_string(),
            ));
        }
        let pool_info = VkCommandPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            queue_family_index: self.queue_family_index,
        };
        let mut pool: VkCommandPool = Default::default();
        // SAFETY: device is valid and create info points to a live local.
        let result = unsafe {
            (self.create_command_pool_fn)(self.raw_device, &pool_info, std::ptr::null(), &mut pool)
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateCommandPool failed during defragmentation with VkResult {result}"
            )));
        }
        let destroy_pool = |pool: VkCommandPool| {
            // SAFETY: pool was created by this device and is no longer used.
            unsafe {
                (self.destroy_command_pool_fn)(self.raw_device, pool, std::ptr::null());
            }
        };
        let allocate_info = VkCommandBufferAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
            p_next: std::ptr::null(),
            command_pool: pool,
            level: VK_COMMAND_LEVEL_PRIMARY,
            command_buffer_count: 1,
        };
        let mut command_buffer: VkCommandBuffer = std::ptr::null_mut();
        // SAFETY: pool is valid and output pointer is valid.
        let result = unsafe {
            (self.allocate_command_buffers)(self.raw_device, &allocate_info, &mut command_buffer)
        };
        if result != VK_SUCCESS {
            destroy_pool(pool);
            return Err(RhiError::BackendInitFailed(format!(
                "vkAllocateCommandBuffers failed during defragmentation with VkResult {result}"
            )));
        }
        let begin_info = VkCommandBufferBeginInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
            p_next: std::ptr::null(),
            flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT,
            inheritance_info: std::ptr::null(),
        };
        // SAFETY: command buffer is allocated and not recording.
        let result = unsafe { (self.begin_command_buffer)(command_buffer, &begin_info) };
        if result != VK_SUCCESS {
            destroy_pool(pool);
            return Err(RhiError::BackendInitFailed(format!(
                "vkBeginCommandBuffer failed during defragmentation with VkResult {result}"
            )));
        }
        for copy in copies {
            let region = VkBufferCopy {
                src_offset: 0,
                dst_offset: 0,
                size: copy.size,
            };
            // SAFETY: both buffers are live and command buffer is recording.
            unsafe {
                (self.cmd_copy_buffer_fn)(command_buffer, copy.src, copy.dst, 1, &region);
            }
        }
        let result = unsafe { (self.end_command_buffer)(command_buffer) };
        if result != VK_SUCCESS {
            destroy_pool(pool);
            return Err(RhiError::BackendInitFailed(format!(
                "vkEndCommandBuffer failed during defragmentation with VkResult {result}"
            )));
        }
        let command_buffers = [command_buffer];
        let submit_info = VkSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
            p_next: std::ptr::null(),
            wait_semaphore_count: 0,
            wait_semaphores: std::ptr::null(),
            wait_dst_stage_mask: std::ptr::null(),
            command_buffer_count: 1,
            command_buffers: command_buffers.as_ptr(),
            signal_semaphore_count: 0,
            signal_semaphores: std::ptr::null(),
        };
        // SAFETY: queue and command buffer belong to this device.
        let result =
            unsafe { (self.queue_submit_fn)(raw_queue, 1, &submit_info, std::ptr::null_mut()) };
        if result != VK_SUCCESS {
            destroy_pool(pool);
            return Err(RhiError::BackendInitFailed(format!(
                "vkQueueSubmit failed during defragmentation with VkResult {result}"
            )));
        }
        // SAFETY: device is valid; waiting idle completes the copy submission.
        let wait_result = unsafe { (self.device_wait_idle_fn)(self.raw_device) };
        destroy_pool(pool);
        if wait_result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkDeviceWaitIdle failed after defragmentation copy with VkResult {wait_result}"
            )));
        }
        Ok(())
    }

    fn create_defrag_replacement_buffer(
        &self,
        allocator: &VmaAllocator,
        buffer: &DefragBufferSnapshot,
        dst_vma: u64,
    ) -> Result<VkBuffer, RhiError> {
        let create_info = VkBufferCreateInfo {
            s_type: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            size: buffer.size,
            usage: buffer.usage_flags,
            sharing_mode: VK_SHARING_MODE_EXCLUSIVE,
            queue_family_index_count: 0,
            p_queue_family_indices: std::ptr::null(),
        };
        let mut raw_buffer: VkBuffer = Default::default();
        // SAFETY: device is valid and create info points to a live local.
        let result = unsafe {
            (self.create_buffer)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw_buffer,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateBuffer failed during defragmentation with VkResult {result}"
            )));
        }
        let mut requirements = VkMemoryRequirements::default();
        // SAFETY: buffer was just created on this device.
        unsafe {
            (self.get_buffer_memory_requirements)(self.raw_device, raw_buffer, &mut requirements);
        }
        let dst_allocation = match allocator.allocation_details(dst_vma) {
            Ok(allocation) => allocation,
            Err(error) => {
                // SAFETY: clean up the buffer created above.
                unsafe { (self.destroy_buffer_fn)(self.raw_device, raw_buffer, std::ptr::null()) };
                return Err(RhiError::BackendInitFailed(format!(
                    "VMA defragmentation destination lookup failed: {error}"
                )));
            }
        };
        if let Err(error) =
            validate_explicit_allocation_binding(allocator, &dst_allocation, &requirements)
        {
            // SAFETY: clean up the buffer created above.
            unsafe { (self.destroy_buffer_fn)(self.raw_device, raw_buffer, std::ptr::null()) };
            return Err(error);
        }
        if let Err(error) =
            allocator.bind_buffer(dst_vma, handle_to_ptr(raw_buffer) as usize as u64)
        {
            // SAFETY: clean up the buffer created above.
            unsafe { (self.destroy_buffer_fn)(self.raw_device, raw_buffer, std::ptr::null()) };
            return Err(RhiError::BackendInitFailed(format!(
                "VMA bind buffer to defragmentation destination failed: {error}"
            )));
        }
        Ok(raw_buffer)
    }

    fn apply_defrag_resource_updates(
        &self,
        allocator: &VmaAllocator,
        pending_buffers: &[DefragPendingBuffer],
        moved_allocations: &[(AllocationHandle, u64)],
    ) -> Result<(), RhiError> {
        let mut first_error: Option<RhiError> = None;
        {
            let mut buffers = self.buffers.lock();
            for pending in pending_buffers {
                let details = match allocator.allocation_details(pending.src_vma) {
                    Ok(details) => details,
                    Err(error) => {
                        if first_error.is_none() {
                            first_error = Some(RhiError::BackendInitFailed(format!(
                                "VMA defragmentation allocation lookup failed: {error}"
                            )));
                        }
                        continue;
                    }
                };
                if let Some(buffer) = buffers.get_mut(&pending.handle)
                    && buffer.allocation.handle == pending.src_vma
                {
                    buffer.raw = pending.new_raw;
                    buffer.allocation = details;
                }
            }
        }
        {
            let mut allocations = self.allocations.lock();
            for &(handle, vma_handle) in moved_allocations {
                let details = match allocator.allocation_details(vma_handle) {
                    Ok(details) => details,
                    Err(error) => {
                        if first_error.is_none() {
                            first_error = Some(RhiError::BackendInitFailed(format!(
                                "VMA defragmentation explicit allocation lookup failed: {error}"
                            )));
                        }
                        continue;
                    }
                };
                if let Some(native) = allocations.get_mut(&handle)
                    && native.allocation.handle == vma_handle
                {
                    native.allocation = details;
                }
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn run_defrag_pass(
        &self,
        allocator: &VmaAllocator,
        mut pass: resonate_vma_sys::DefragmentationPass,
    ) -> Result<(bool, u32), RhiError> {
        let moves = pass.moves();
        let buffer_snapshots: FastHashMap<u64, DefragBufferSnapshot> = self
            .buffers
            .lock()
            .iter()
            .map(|(&handle, buffer)| {
                (
                    buffer.allocation.handle,
                    DefragBufferSnapshot {
                        handle,
                        raw: buffer.raw,
                        size: buffer.size,
                        usage_flags: buffer.usage_flags,
                        mapped: buffer.mapped,
                    },
                )
            })
            .collect();
        let allocation_snapshots: FastHashMap<u64, DefragAllocationSnapshot> = self
            .allocations
            .lock()
            .iter()
            .map(|(&handle, native)| {
                (
                    native.allocation.handle,
                    DefragAllocationSnapshot {
                        handle,
                        size: native.allocation.size,
                        mapped: native.mapped,
                        host_visible: native.host_visible,
                        bound_buffer: native.bound_buffer,
                        bound_texture: native.bound_texture,
                    },
                )
            })
            .collect();
        let referenced_by_command_lists: Vec<BufferHandle> = self
            .command_lists
            .lock()
            .values()
            .flat_map(|list| list.referenced_buffers.iter().copied())
            .collect();

        let mut pending_buffers: Vec<DefragPendingBuffer> = Vec::new();
        let mut gpu_copies: Vec<DefragGpuCopy> = Vec::new();
        let mut moved_allocations: Vec<(AllocationHandle, u64)> = Vec::new();
        let mut ignored = 0u32;
        let mut failure: Option<RhiError> = None;

        for (index, mv) in moves.iter().copied().enumerate() {
            let mut accepted = false;
            if mv.src_allocation != 0 && mv.dst_allocation != 0 {
                if let Some(buffer) = buffer_snapshots.get(&mv.src_allocation) {
                    let explicit = allocation_snapshots.get(&mv.src_allocation);
                    let locked = buffer.mapped
                        || explicit.is_some_and(|allocation| allocation.mapped)
                        || referenced_by_command_lists.contains(&buffer.handle);
                    let transfer_capable = buffer.usage_flags
                        & (VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT)
                        == (VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT);
                    if !locked && buffer.size > 0 && transfer_capable {
                        match self.create_defrag_replacement_buffer(
                            allocator,
                            buffer,
                            mv.dst_allocation,
                        ) {
                            Ok(new_raw) => {
                                gpu_copies.push(DefragGpuCopy {
                                    src: buffer.raw,
                                    dst: new_raw,
                                    size: buffer.size,
                                });
                                pending_buffers.push(DefragPendingBuffer {
                                    handle: buffer.handle,
                                    old_raw: buffer.raw,
                                    new_raw,
                                    src_vma: mv.src_allocation,
                                });
                                if let Some(explicit) = explicit {
                                    moved_allocations.push((explicit.handle, mv.src_allocation));
                                }
                                accepted = true;
                            }
                            Err(error) => {
                                failure = Some(error);
                                break;
                            }
                        }
                    }
                } else if let Some(allocation) = allocation_snapshots.get(&mv.src_allocation)
                    && !allocation.mapped
                    && allocation.bound_buffer.is_none()
                    && allocation.bound_texture.is_none()
                {
                    if allocation.host_visible {
                        if copy_defrag_allocation_contents(
                            allocator,
                            mv.src_allocation,
                            mv.dst_allocation,
                            allocation.size,
                        ) {
                            moved_allocations.push((allocation.handle, mv.src_allocation));
                            accepted = true;
                        }
                    } else {
                        moved_allocations.push((allocation.handle, mv.src_allocation));
                        accepted = true;
                    }
                }
            }
            if accepted {
                pass.set_operation(index as u32, DefragmentationMoveOperation::Copy);
            } else {
                pass.set_operation(index as u32, DefragmentationMoveOperation::Ignore);
                ignored = ignored.saturating_add(1);
            }
        }

        if let Some(error) = failure {
            for pending in &pending_buffers {
                // SAFETY: new buffer was created by this device and not published.
                unsafe {
                    (self.destroy_buffer_fn)(self.raw_device, pending.new_raw, std::ptr::null());
                }
            }
            drop(pass);
            return Err(error);
        }
        if let Err(error) = self.submit_defrag_buffer_copies(&gpu_copies) {
            for pending in &pending_buffers {
                // SAFETY: new buffer was created by this device and not published.
                unsafe {
                    (self.destroy_buffer_fn)(self.raw_device, pending.new_raw, std::ptr::null());
                }
            }
            drop(pass);
            return Err(error);
        }
        for pending in &pending_buffers {
            // SAFETY: the GPU copy finished and no live command list references
            // this buffer; old storage can be released before VMA commits.
            unsafe {
                (self.destroy_buffer_fn)(self.raw_device, pending.old_raw, std::ptr::null());
            }
        }
        let end_result = pass.end();
        let update_result =
            self.apply_defrag_resource_updates(allocator, &pending_buffers, &moved_allocations);
        let more = match end_result {
            Ok(more) => more,
            Err(error) => {
                let _ = update_result;
                return Err(RhiError::BackendInitFailed(format!(
                    "VMA defragmentation pass failed: {error}"
                )));
            }
        };
        update_result?;
        let moved_buffer_handles: Vec<BufferHandle> = pending_buffers
            .iter()
            .map(|pending| pending.handle)
            .collect();
        self.refresh_binding_sets_for_moved_buffers(&moved_buffer_handles)?;
        Ok((more, ignored))
    }

    fn note_command_buffer_buffer(&self, list: CommandListHandle, buffer: BufferHandle) {
        if let Some(command_list) = self.command_lists.lock().get_mut(&list)
            && !command_list.referenced_buffers.contains(&buffer)
        {
            command_list.referenced_buffers.push(buffer);
        }
    }

    fn write_binding_set_descriptors(
        &self,
        sets: &[VkDescriptorSet; 4],
        layout: BindingLayoutHandle,
        writes: &[BindingSetWrite],
    ) -> Result<(), RhiError> {
        let bindings = self
            .binding_layouts
            .lock()
            .get(&layout)
            .map(|layout| layout.bindings.clone())
            .ok_or(RhiError::InvalidHandle("binding layout"))?;
        let mut payloads: Vec<DescriptorPayload> = Vec::with_capacity(writes.len());
        let mut resolved_types: Vec<i32> = Vec::with_capacity(writes.len());
        for write in writes {
            let binding = bindings
                .iter()
                .find(|binding| binding.group == write.group && binding.binding == write.binding)
                .copied()
                .ok_or_else(|| {
                    RhiError::InvalidArgument(format!(
                        "binding ({}, {}) is not declared in the binding layout",
                        write.group, write.binding
                    ))
                })?;
            let descriptor_type = vk_descriptor_type(binding.kind, binding.dynamic_offset);
            let payload = match (binding.kind, write.resource) {
                (
                    BindingType::UniformBuffer | BindingType::StorageBuffer,
                    BindingResource::Buffer {
                        buffer,
                        offset,
                        size,
                    },
                ) => {
                    let raw = self
                        .buffers
                        .lock()
                        .get(&buffer)
                        .map(|buffer| buffer.raw)
                        .ok_or(RhiError::InvalidHandle("buffer"))?;
                    DescriptorPayload::Buffer(VkDescriptorBufferInfo {
                        buffer: raw,
                        offset,
                        range: size,
                    })
                }
                (
                    BindingType::SampledTexture
                    | BindingType::InputAttachment
                    | BindingType::StorageTexture,
                    BindingResource::TextureView(view),
                ) => {
                    let raw = self
                        .image_views
                        .lock()
                        .get(&view)
                        .map(|view| view.raw)
                        .ok_or(RhiError::InvalidHandle("texture view"))?;
                    let image_layout = if binding.kind == BindingType::StorageTexture {
                        VK_IMAGE_LAYOUT_GENERAL
                    } else {
                        VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
                    };
                    DescriptorPayload::Image(VkDescriptorImageInfo {
                        sampler: Default::default(),
                        image_view: raw,
                        image_layout,
                    })
                }
                (BindingType::Sampler, BindingResource::Sampler(sampler)) => {
                    let raw = self
                        .samplers
                        .lock()
                        .get(&sampler)
                        .map(|sampler| sampler.raw)
                        .ok_or(RhiError::InvalidHandle("sampler"))?;
                    DescriptorPayload::Image(VkDescriptorImageInfo {
                        sampler: raw,
                        image_view: Default::default(),
                        image_layout: 0,
                    })
                }
                (
                    BindingType::CombinedImageSampler,
                    BindingResource::CombinedImageSampler { view, sampler },
                ) => {
                    let raw_view = self
                        .image_views
                        .lock()
                        .get(&view)
                        .map(|view| view.raw)
                        .ok_or(RhiError::InvalidHandle("texture view"))?;
                    let raw_sampler = self
                        .samplers
                        .lock()
                        .get(&sampler)
                        .map(|sampler| sampler.raw)
                        .ok_or(RhiError::InvalidHandle("sampler"))?;
                    DescriptorPayload::Image(VkDescriptorImageInfo {
                        sampler: raw_sampler,
                        image_view: raw_view,
                        image_layout: VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
                    })
                }
                _ => {
                    return Err(RhiError::InvalidArgument(format!(
                        "binding resource does not match binding ({}, {}) type {:?}",
                        write.group, write.binding, binding.kind
                    )));
                }
            };
            payloads.push(payload);
            resolved_types.push(descriptor_type);
        }
        let mut descriptor_writes: Vec<VkWriteDescriptorSet> = Vec::with_capacity(writes.len());
        for (index, write) in writes.iter().enumerate() {
            if write.group >= 4 {
                return Err(RhiError::InvalidArgument(format!(
                    "binding group {} exceeds four physical binding groups",
                    write.group
                )));
            }
            let (p_image_info, p_buffer_info) = match &payloads[index] {
                DescriptorPayload::Image(image) => {
                    (image as *const VkDescriptorImageInfo, std::ptr::null())
                }
                DescriptorPayload::Buffer(buffer) => {
                    (std::ptr::null(), buffer as *const VkDescriptorBufferInfo)
                }
            };
            descriptor_writes.push(VkWriteDescriptorSet {
                s_type: VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET,
                p_next: std::ptr::null(),
                dst_set: sets[write.group as usize],
                dst_binding: write.binding,
                dst_array_element: write.array_index,
                descriptor_count: 1,
                descriptor_type: resolved_types[index],
                p_image_info,
                p_buffer_info,
                p_texel_buffer_view: std::ptr::null(),
            });
        }
        // SAFETY: descriptor sets belong to this device, and all payload
        // pointers reference the live `payloads` vector.
        unsafe {
            (self.update_descriptor_sets_fn)(
                self.raw_device,
                descriptor_writes.len() as u32,
                descriptor_writes.as_ptr(),
                0,
                std::ptr::null(),
            );
        }
        Ok(())
    }

    fn refresh_binding_sets_for_moved_buffers(
        &self,
        moved_buffers: &[BufferHandle],
    ) -> Result<(), RhiError> {
        if moved_buffers.is_empty() {
            return Ok(());
        }
        let candidates: Vec<(
            [VkDescriptorSet; 4],
            BindingLayoutHandle,
            Vec<BindingSetWrite>,
        )> = {
            let binding_sets = self.binding_sets.lock();
            binding_sets
                .values()
                .filter_map(|set| {
                    let references_moved = set.writes.iter().any(|write| {
                        matches!(
                            write.resource,
                            BindingResource::Buffer { buffer, .. }
                                if moved_buffers.contains(&buffer)
                        )
                    });
                    references_moved.then(|| (set.sets, set.layout, set.writes.clone()))
                })
                .collect()
        };
        for (sets, layout, writes) in candidates {
            self.write_binding_set_descriptors(&sets, layout, &writes)?;
        }
        Ok(())
    }
}

impl BackendDevice for VulkanDevice {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn backend_kind(&self) -> BackendKind {
        BackendKind::Vulkan
    }

    fn drain_diagnostics(&self) -> Vec<resonate_rhi::RhiDiagnostic> {
        self.inner
            .validation_report
            .as_ref()
            .map(|report| report.drain_messages())
            .unwrap_or_default()
    }

    fn memory_info(&self) -> Result<Option<MemoryInfo>, RhiError> {
        let (memory_properties, budget) = if self.memory_budget_enabled
            && let Some(get_memory_properties2) = self.get_memory_properties2_fn
        {
            let mut budget = VkPhysicalDeviceMemoryBudgetPropertiesEXT {
                s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT,
                p_next: std::ptr::null_mut(),
                heap_budget: [0; 16],
                heap_usage: [0; 16],
            };
            let mut properties = VkPhysicalDeviceMemoryProperties2 {
                s_type: VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_PROPERTIES_2,
                p_next: (&mut budget as *mut VkPhysicalDeviceMemoryBudgetPropertiesEXT).cast(),
                memory_properties: VkPhysicalDeviceMemoryProperties::default(),
            };
            // SAFETY: physical device is valid and the feature chain uses
            // matching Vulkan structures; output pointers are valid.
            unsafe { (get_memory_properties2)(self.physical_device, &mut properties) };
            (Some(properties.memory_properties), Some(budget))
        } else {
            (
                self.inner
                    .memory_properties
                    .get(self.adapter_index)
                    .copied(),
                None,
            )
        };
        let mut heaps = Vec::new();
        if let Some(memory_properties) = memory_properties {
            for index in 0..memory_properties.memory_heap_count.min(16) as usize {
                let heap = memory_properties.memory_heaps[index];
                let heap_budget = budget.as_ref().map(|budget| budget.heap_budget[index]);
                let heap_usage = budget.as_ref().map(|budget| budget.heap_usage[index]);
                heaps.push(MemoryHeapInfo {
                    index: index as u32,
                    device_local: heap.flags & VK_MEMORY_HEAP_DEVICE_LOCAL_BIT != 0,
                    size_bytes: heap.size,
                    budget_bytes: heap_budget,
                    usage_bytes: heap_usage,
                });
            }
        }
        let mut allocation_count = 0u64;
        let mut allocated_bytes = 0u64;
        let mut mapped_bytes = 0u64;
        for buffer in self.buffers.lock().values() {
            allocation_count = allocation_count.saturating_add(1);
            allocated_bytes = allocated_bytes.saturating_add(buffer.allocation_size);
            if buffer.mapped {
                mapped_bytes = mapped_bytes.saturating_add(buffer.allocation_size);
            }
        }
        for image in self.images.lock().values() {
            if !image.owned {
                continue;
            }
            allocation_count = allocation_count.saturating_add(1);
            allocated_bytes = allocated_bytes.saturating_add(image.allocation_size);
        }
        Ok(Some(MemoryInfo {
            allocation_count,
            allocated_bytes,
            mapped_bytes,
            heaps,
        }))
    }

    fn memory_statistics(&self) -> Result<Option<resonate_rhi::MemoryStatistics>, RhiError> {
        let Some(allocator) = self.vma_allocator.as_ref() else {
            return Ok(None);
        };
        let statistics = allocator.statistics();
        Ok(Some(resonate_rhi::MemoryStatistics {
            block_count: statistics.block_count,
            allocation_count: statistics.allocation_count,
            block_bytes: statistics.block_bytes,
            allocation_bytes: statistics.allocation_bytes,
            unused_range_count: statistics.unused_range_count,
        }))
    }

    fn memory_heap_budgets(&self) -> Result<Option<Vec<resonate_rhi::MemoryHeapBudget>>, RhiError> {
        let Some(allocator) = self.vma_allocator.as_ref() else {
            return Ok(None);
        };
        let heap_count = self
            .inner
            .memory_properties
            .get(self.adapter_index)
            .map(|properties| properties.memory_heap_count)
            .unwrap_or(0);
        let budgets = (0..heap_count)
            .map(|heap_index| {
                let budget = allocator.heap_budget(heap_count, heap_index);
                resonate_rhi::MemoryHeapBudget {
                    heap_index,
                    block_count: budget.block_count,
                    allocation_count: budget.allocation_count,
                    block_bytes: budget.block_bytes,
                    allocation_bytes: budget.allocation_bytes,
                    usage_bytes: budget.usage_bytes,
                    budget_bytes: budget.budget_bytes,
                }
            })
            .collect();
        Ok(Some(budgets))
    }

    fn defragment_memory(
        &self,
        options: &DefragmentationOptions,
    ) -> Result<Option<DefragmentationStats>, RhiError> {
        let allocator = self.vma_allocator()?;
        // Defragmentation operates at a safe point with no GPU work in flight.
        let result = unsafe { (self.device_wait_idle_fn)(self.raw_device) };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkDeviceWaitIdle failed before defragmentation with VkResult {result}"
            )));
        }
        let algorithm = match options.strategy {
            DefragmentationStrategy::Fast => DefragmentationAlgorithm::Fast,
            DefragmentationStrategy::Balanced => DefragmentationAlgorithm::Balanced,
            DefragmentationStrategy::Full => DefragmentationAlgorithm::Full,
            DefragmentationStrategy::Extensive => DefragmentationAlgorithm::Extensive,
        };
        let session = allocator
            .begin_defragmentation(
                algorithm,
                options.max_bytes_per_pass,
                options.max_allocations_per_pass,
            )
            .map_err(|error| {
                RhiError::BackendInitFailed(format!("VMA begin defragmentation failed: {error}"))
            })?;
        let mut allocations_ignored = 0u32;
        for _ in 0..options.max_passes {
            let pass = session.begin_pass().map_err(|error| {
                RhiError::BackendInitFailed(format!(
                    "VMA begin defragmentation pass failed: {error}"
                ))
            })?;
            let Some(pass) = pass else {
                break;
            };
            let (more, pass_ignored) = self.run_defrag_pass(allocator, pass)?;
            allocations_ignored = allocations_ignored.saturating_add(pass_ignored);
            if !more {
                break;
            }
        }
        let stats = session.finish();
        Ok(Some(DefragmentationStats {
            allocations_moved: stats.allocations_moved,
            bytes_moved: stats.bytes_moved,
            device_memory_blocks_freed: stats.device_memory_blocks_freed,
            bytes_freed: stats.bytes_freed,
            allocations_ignored,
        }))
    }

    fn create_allocation(
        &self,
        handle: AllocationHandle,
        desc: &AllocationDesc,
    ) -> Result<(), RhiError> {
        let allocator = self.vma_allocator()?;
        let allocation = allocator
            .allocate_memory(
                desc.size,
                desc.alignment,
                u32::MAX,
                vma_memory_class(desc.memory),
                desc.dedicated,
            )
            .map_err(|error| {
                RhiError::BackendInitFailed(format!("VMA explicit allocation failed: {error}"))
            })?;
        self.allocations.lock().insert(
            handle,
            NativeAllocation {
                allocation,
                mapped: false,
                host_visible: matches!(desc.memory, MemoryKind::Upload | MemoryKind::Readback),
                bound_buffer: None,
                bound_texture: None,
            },
        );
        Ok(())
    }

    fn destroy_allocation(&self, handle: AllocationHandle) -> Result<(), RhiError> {
        let native = self
            .allocations
            .lock()
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("allocation"))?;
        if let Some(allocator) = self.vma_allocator.as_ref() {
            if native.mapped {
                allocator.unmap(native.allocation.handle);
            }
            allocator.free_allocation(native.allocation.handle);
        }
        Ok(())
    }

    fn map_allocation(
        &self,
        handle: AllocationHandle,
        offset: u64,
        size: u64,
    ) -> Result<*mut u8, RhiError> {
        let mut allocations = self.allocations.lock();
        let native = allocations
            .get_mut(&handle)
            .ok_or(RhiError::InvalidHandle("allocation"))?;
        if native.mapped {
            return Err(RhiError::ResourceInUse("allocation is already mapped"));
        }
        let end = offset
            .checked_add(size)
            .ok_or_else(|| RhiError::InvalidArgument("mapped range overflows".to_string()))?;
        if size == 0 || end > native.allocation.size {
            return Err(RhiError::InvalidArgument(format!(
                "mapped allocation range [{offset}, {end}) exceeds allocation size {}",
                native.allocation.size
            )));
        }
        let offset_usize = usize::try_from(offset).map_err(|_| {
            RhiError::InvalidArgument(
                "mapped allocation offset exceeds host address space".to_string(),
            )
        })?;
        let allocator = self.vma_allocator()?;
        let ptr = allocator.map(native.allocation.handle).map_err(|error| {
            RhiError::BackendInitFailed(format!("VMA map allocation failed: {error}"))
        })?;
        if ptr.is_null() {
            allocator.unmap(native.allocation.handle);
            return Err(RhiError::BackendInitFailed(
                "VMA map allocation returned a null pointer".to_string(),
            ));
        }
        native.mapped = true;
        // SAFETY: the mapping covers the full allocation and the requested
        // range was validated against its size.
        Ok(unsafe { ptr.add(offset_usize) })
    }

    fn unmap_allocation(&self, handle: AllocationHandle) -> Result<(), RhiError> {
        let mut allocations = self.allocations.lock();
        let native = allocations
            .get_mut(&handle)
            .ok_or(RhiError::InvalidHandle("allocation"))?;
        if !native.mapped {
            return Err(RhiError::InvalidArgument(
                "allocation is not mapped".to_string(),
            ));
        }
        let allocator = self.vma_allocator()?;
        allocator.unmap(native.allocation.handle);
        native.mapped = false;
        Ok(())
    }

    fn flush_allocation_range(
        &self,
        handle: AllocationHandle,
        offset: u64,
        size: u64,
    ) -> Result<(), RhiError> {
        let allocation = self
            .allocations
            .lock()
            .get(&handle)
            .map(|native| native.allocation.handle)
            .ok_or(RhiError::InvalidHandle("allocation"))?;
        let allocator = self.vma_allocator()?;
        allocator.flush(allocation, offset, size).map_err(|error| {
            RhiError::BackendInitFailed(format!("VMA flush allocation failed: {error}"))
        })
    }

    fn invalidate_allocation_range(
        &self,
        handle: AllocationHandle,
        offset: u64,
        size: u64,
    ) -> Result<(), RhiError> {
        let allocation = self
            .allocations
            .lock()
            .get(&handle)
            .map(|native| native.allocation.handle)
            .ok_or(RhiError::InvalidHandle("allocation"))?;
        let allocator = self.vma_allocator()?;
        allocator
            .invalidate(allocation, offset, size)
            .map_err(|error| {
                RhiError::BackendInitFailed(format!("VMA invalidate allocation failed: {error}"))
            })
    }

    fn create_queue(&self, handle: QueueHandle, kind: QueueKind) -> Result<(), RhiError> {
        if !queue_kind_supported(self.queue_family_flags, kind) {
            return Err(RhiError::UnsupportedQueue(kind));
        }
        let mut raw_queue: VkQueue = std::ptr::null_mut();
        // SAFETY: device is valid and queue family/index are valid.
        unsafe {
            (self.get_device_queue)(self.raw_device, self.queue_family_index, 0, &mut raw_queue);
        }
        if raw_queue.is_null() {
            return Err(RhiError::BackendInitFailed(
                "vkGetDeviceQueue returned a null queue".to_string(),
            ));
        }
        let mut queues = self.queues.lock();
        queues.insert(
            handle,
            DeviceQueueResource {
                raw: raw_queue,
                kind,
            },
        );
        Ok(())
    }

    fn destroy_queue(&self, handle: QueueHandle) -> Result<(), RhiError> {
        let mut queues = self.queues.lock();
        queues
            .remove(&handle)
            .map(|_| ())
            .ok_or(RhiError::InvalidHandle("queue"))
    }

    fn create_buffer_with_allocation(
        &self,
        handle: BufferHandle,
        desc: &BufferDesc,
        allocation_handle: AllocationHandle,
    ) -> Result<(), RhiError> {
        let allocation = self
            .allocations
            .lock()
            .get(&allocation_handle)
            .map(|native| native.allocation)
            .ok_or(RhiError::InvalidHandle("allocation"))?;
        let usage = buffer_usage_flags(desc.usage);
        let create_info = VkBufferCreateInfo {
            s_type: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            size: desc.size,
            usage,
            sharing_mode: VK_SHARING_MODE_EXCLUSIVE,
            queue_family_index_count: 0,
            p_queue_family_indices: std::ptr::null(),
        };
        let mut raw_buffer: VkBuffer = Default::default();
        // SAFETY: device is valid, create info points to a live local, and
        // the output handle pointer is valid.
        let result = unsafe {
            (self.create_buffer)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw_buffer,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateBuffer failed with VkResult {result}"
            )));
        }
        let mut requirements = VkMemoryRequirements::default();
        // SAFETY: buffer was just created on this device.
        unsafe {
            (self.get_buffer_memory_requirements)(self.raw_device, raw_buffer, &mut requirements);
        }
        let allocator = match self.vma_allocator() {
            Ok(allocator) => allocator,
            Err(error) => {
                // SAFETY: clean up the buffer created above.
                unsafe { (self.destroy_buffer_fn)(self.raw_device, raw_buffer, std::ptr::null()) };
                return Err(error);
            }
        };
        if let Err(error) =
            validate_explicit_allocation_binding(allocator, &allocation, &requirements)
        {
            // SAFETY: clean up the buffer created above.
            unsafe { (self.destroy_buffer_fn)(self.raw_device, raw_buffer, std::ptr::null()) };
            return Err(error);
        }
        if let Err(error) =
            allocator.bind_buffer(allocation.handle, handle_to_ptr(raw_buffer) as usize as u64)
        {
            // SAFETY: clean up the buffer created above.
            unsafe { (self.destroy_buffer_fn)(self.raw_device, raw_buffer, std::ptr::null()) };
            return Err(RhiError::BackendInitFailed(format!(
                "VMA bind buffer to explicit allocation failed: {error}"
            )));
        }
        self.buffers.lock().insert(
            handle,
            NativeBuffer {
                raw: raw_buffer,
                allocation,
                allocation_size: requirements.size,
                memory_type_index: allocation.memory_type_index,
                size: desc.size,
                usage_flags: usage,
                mapped: false,
                owns_allocation: false,
                explicit_allocation: Some(allocation_handle),
            },
        );
        if let Some(native) = self.allocations.lock().get_mut(&allocation_handle) {
            native.bound_buffer = Some(handle);
        }
        Ok(())
    }

    fn create_buffer(&self, handle: BufferHandle, desc: &BufferDesc) -> Result<(), RhiError> {
        let usage = buffer_usage_flags(desc.usage);
        let create_info = VkBufferCreateInfo {
            s_type: VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            size: desc.size,
            usage,
            sharing_mode: VK_SHARING_MODE_EXCLUSIVE,
            queue_family_index_count: 0,
            p_queue_family_indices: std::ptr::null(),
        };
        let mut raw_buffer: VkBuffer = Default::default();
        // SAFETY: device is valid, create info points to a live local, and
        // the output handle pointer is valid.
        let result = unsafe {
            (self.create_buffer)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw_buffer,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateBuffer failed with VkResult {result}"
            )));
        }
        let mut requirements = VkMemoryRequirements::default();
        // SAFETY: buffer was just created on this device.
        unsafe {
            (self.get_buffer_memory_requirements)(self.raw_device, raw_buffer, &mut requirements);
        }
        let allocation = match self.vma_allocator() {
            Ok(allocator) => allocator.allocate_buffer(
                handle_to_ptr(raw_buffer) as usize as u64,
                vma_memory_class(desc.memory),
                false,
            ),
            Err(error) => {
                // SAFETY: clean up the buffer created above.
                unsafe { (self.destroy_buffer_fn)(self.raw_device, raw_buffer, std::ptr::null()) };
                return Err(error);
            }
        };
        let allocation = match allocation {
            Ok(allocation) => allocation,
            Err(error) => {
                // SAFETY: clean up the buffer created above.
                unsafe { (self.destroy_buffer_fn)(self.raw_device, raw_buffer, std::ptr::null()) };
                return Err(RhiError::BackendInitFailed(format!(
                    "VMA buffer allocation failed: {error}"
                )));
            }
        };
        let memory_type_index = allocation.memory_type_index;
        let mut buffers = self.buffers.lock();
        buffers.insert(
            handle,
            NativeBuffer {
                raw: raw_buffer,
                allocation,
                allocation_size: requirements.size,
                memory_type_index,
                size: desc.size,
                usage_flags: usage,
                mapped: false,
                owns_allocation: true,
                explicit_allocation: None,
            },
        );
        Ok(())
    }

    fn destroy_buffer(&self, handle: BufferHandle) -> Result<(), RhiError> {
        let mut buffers = self.buffers.lock();
        let buffer = buffers
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("buffer"))?;
        drop(buffers);
        if let Some(allocation_handle) = buffer.explicit_allocation
            && let Some(native) = self.allocations.lock().get_mut(&allocation_handle)
            && native.allocation.handle == buffer.allocation.handle
        {
            native.bound_buffer = None;
        }
        self.destroy_native_buffer(&buffer);
        Ok(())
    }

    fn map_buffer(
        &self,
        handle: BufferHandle,
        offset: u64,
        size: u64,
    ) -> Result<*mut u8, RhiError> {
        let mut buffers = self.buffers.lock();
        let buffer = buffers
            .get_mut(&handle)
            .ok_or(RhiError::InvalidHandle("buffer"))?;
        if buffer.mapped {
            return Err(RhiError::ResourceInUse("buffer is already mapped"));
        }
        let end = offset
            .checked_add(size)
            .ok_or_else(|| RhiError::InvalidArgument("mapped range overflows".to_string()))?;
        if size == 0 || end > buffer.allocation_size {
            return Err(RhiError::InvalidArgument(format!(
                "mapped range [{offset}, {end}) exceeds buffer allocation size {}",
                buffer.allocation_size
            )));
        }
        let offset_usize = usize::try_from(offset).map_err(|_| {
            RhiError::InvalidArgument("mapped buffer offset exceeds host address space".to_string())
        })?;
        let allocator = self.vma_allocator()?;
        let allocation = buffer.allocation.handle;
        let ptr = allocator.map(allocation).map_err(|error| {
            RhiError::BackendInitFailed(format!("VMA map allocation failed: {error}"))
        })?;
        if ptr.is_null() {
            allocator.unmap(allocation);
            return Err(RhiError::BackendInitFailed(
                "VMA map allocation returned a null pointer".to_string(),
            ));
        }
        buffer.mapped = true;
        // SAFETY: the mapping covers at least `offset + size` bytes, checked
        // against `allocation_size` above.
        Ok(unsafe { ptr.add(offset_usize) })
    }

    fn unmap_buffer(&self, handle: BufferHandle) -> Result<(), RhiError> {
        let mut buffers = self.buffers.lock();
        let buffer = buffers
            .get_mut(&handle)
            .ok_or(RhiError::InvalidHandle("buffer"))?;
        if !buffer.mapped {
            return Err(RhiError::InvalidArgument(
                "buffer is not mapped".to_string(),
            ));
        }
        let allocator = self.vma_allocator()?;
        allocator.unmap(buffer.allocation.handle);
        buffer.mapped = false;
        Ok(())
    }

    fn flush_buffer_range(
        &self,
        handle: BufferHandle,
        offset: u64,
        size: u64,
    ) -> Result<(), RhiError> {
        self.flush_or_invalidate_buffer_range(handle, offset, size, true)
    }

    fn invalidate_buffer_range(
        &self,
        handle: BufferHandle,
        offset: u64,
        size: u64,
    ) -> Result<(), RhiError> {
        self.flush_or_invalidate_buffer_range(handle, offset, size, false)
    }

    fn create_texture_with_allocation(
        &self,
        handle: TextureHandle,
        desc: &TextureDesc,
        allocation_handle: AllocationHandle,
    ) -> Result<(), RhiError> {
        let allocation = self
            .allocations
            .lock()
            .get(&allocation_handle)
            .map(|native| native.allocation)
            .ok_or(RhiError::InvalidHandle("allocation"))?;
        let format = vk_format(desc.format)?;
        let image_type = vk_image_type(desc.dimension)?;
        let samples = vk_sample_count(desc.sample_count)?;
        let is_3d = desc.dimension == TextureDimension::D3;
        let extent = VkExtent3D {
            width: desc.width,
            height: desc.height,
            depth: if is_3d { desc.depth_or_layers } else { 1 },
        };
        let array_layers = if is_3d { 1 } else { desc.depth_or_layers };
        let cube_compatible =
            desc.dimension == TextureDimension::D2 && array_layers >= 6 && array_layers % 6 == 0;
        let usage = vk_image_usage(desc.usage);
        let mut image_flags = 0u32;
        if cube_compatible {
            image_flags |= VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT;
        }
        if !desc.format.is_depth_stencil() {
            image_flags |= VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT;
        }
        let create_info = VkImageCreateInfo {
            s_type: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: image_flags,
            image_type,
            format,
            extent,
            mip_levels: desc.mip_levels,
            array_layers,
            samples,
            tiling: VK_IMAGE_TILING_OPTIMAL,
            usage,
            sharing_mode: VK_SHARING_MODE_EXCLUSIVE,
            queue_family_index_count: 0,
            p_queue_family_indices: std::ptr::null(),
            initial_layout: vk_image_layout(desc.initial_state.layout),
        };
        let mut raw_image: VkImage = Default::default();
        // SAFETY: device is valid, create info points to a live local, and
        // the output handle pointer is valid.
        let result = unsafe {
            (self.create_image)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw_image,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateImage failed with VkResult {result}"
            )));
        }
        let mut requirements = VkMemoryRequirements::default();
        // SAFETY: image was just created on this device.
        unsafe {
            (self.get_image_memory_requirements)(self.raw_device, raw_image, &mut requirements);
        }
        let allocator = match self.vma_allocator() {
            Ok(allocator) => allocator,
            Err(error) => {
                // SAFETY: clean up the image created above.
                unsafe { (self.destroy_image_fn)(self.raw_device, raw_image, std::ptr::null()) };
                return Err(error);
            }
        };
        if let Err(error) =
            validate_explicit_allocation_binding(allocator, &allocation, &requirements)
        {
            // SAFETY: clean up the image created above.
            unsafe { (self.destroy_image_fn)(self.raw_device, raw_image, std::ptr::null()) };
            return Err(error);
        }
        if let Err(error) =
            allocator.bind_image(allocation.handle, handle_to_ptr(raw_image) as usize as u64)
        {
            // SAFETY: clean up the image created above.
            unsafe { (self.destroy_image_fn)(self.raw_device, raw_image, std::ptr::null()) };
            return Err(RhiError::BackendInitFailed(format!(
                "VMA bind image to explicit allocation failed: {error}"
            )));
        }
        self.images.lock().insert(
            handle,
            NativeImage {
                raw: raw_image,
                allocation: Some(allocation),
                allocation_size: requirements.size,
                memory_type_index: allocation.memory_type_index,
                format: desc.format,
                dimension: desc.dimension,
                width: desc.width,
                height: desc.height,
                depth_or_layers: desc.depth_or_layers,
                owned: true,
                owns_allocation: false,
                explicit_allocation: Some(allocation_handle),
                needs_initial_transition: false,
            },
        );
        if let Some(native) = self.allocations.lock().get_mut(&allocation_handle) {
            native.bound_texture = Some(handle);
        }
        Ok(())
    }

    fn create_texture(&self, handle: TextureHandle, desc: &TextureDesc) -> Result<(), RhiError> {
        let format = vk_format(desc.format)?;
        let image_type = vk_image_type(desc.dimension)?;
        let samples = vk_sample_count(desc.sample_count)?;
        let is_3d = desc.dimension == TextureDimension::D3;
        let extent = VkExtent3D {
            width: desc.width,
            height: desc.height,
            depth: if is_3d { desc.depth_or_layers } else { 1 },
        };
        let array_layers = if is_3d { 1 } else { desc.depth_or_layers };
        let cube_compatible =
            desc.dimension == TextureDimension::D2 && array_layers >= 6 && array_layers % 6 == 0;
        let usage = vk_image_usage(desc.usage);
        let mut image_flags = 0u32;
        if cube_compatible {
            image_flags |= VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT;
        }
        if !desc.format.is_depth_stencil() {
            image_flags |= VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT;
        }
        let create_info = VkImageCreateInfo {
            s_type: VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: image_flags,
            image_type,
            format,
            extent,
            mip_levels: desc.mip_levels,
            array_layers,
            samples,
            tiling: VK_IMAGE_TILING_OPTIMAL,
            usage,
            sharing_mode: VK_SHARING_MODE_EXCLUSIVE,
            queue_family_index_count: 0,
            p_queue_family_indices: std::ptr::null(),
            initial_layout: vk_image_layout(desc.initial_state.layout),
        };
        let mut raw_image: VkImage = Default::default();
        // SAFETY: device is valid, create info points to a live local, and
        // the output handle pointer is valid.
        let result = unsafe {
            (self.create_image)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw_image,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateImage failed with VkResult {result}"
            )));
        }
        let mut requirements = VkMemoryRequirements::default();
        // SAFETY: image was just created on this device.
        unsafe {
            (self.get_image_memory_requirements)(self.raw_device, raw_image, &mut requirements);
        }
        let allocation = match self.vma_allocator() {
            Ok(allocator) => allocator.allocate_image(
                handle_to_ptr(raw_image) as usize as u64,
                vma_memory_class(desc.memory),
                false,
            ),
            Err(error) => {
                // SAFETY: clean up the image created above.
                unsafe { (self.destroy_image_fn)(self.raw_device, raw_image, std::ptr::null()) };
                return Err(error);
            }
        };
        let allocation = match allocation {
            Ok(allocation) => allocation,
            Err(error) => {
                // SAFETY: clean up the image created above.
                unsafe { (self.destroy_image_fn)(self.raw_device, raw_image, std::ptr::null()) };
                return Err(RhiError::BackendInitFailed(format!(
                    "VMA image allocation failed: {error}"
                )));
            }
        };
        let memory_type_index = allocation.memory_type_index;
        let mut images = self.images.lock();
        images.insert(
            handle,
            NativeImage {
                raw: raw_image,
                allocation: Some(allocation),
                allocation_size: requirements.size,
                memory_type_index,
                format: desc.format,
                dimension: desc.dimension,
                width: desc.width,
                height: desc.height,
                depth_or_layers: desc.depth_or_layers,
                owned: true,
                owns_allocation: true,
                explicit_allocation: None,
                needs_initial_transition: false,
            },
        );
        Ok(())
    }

    fn destroy_texture(&self, handle: TextureHandle) -> Result<(), RhiError> {
        let mut images = self.images.lock();
        let image = images
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("texture"))?;
        drop(images);
        if let Some(allocation_handle) = image.explicit_allocation
            && let Some(native) = self.allocations.lock().get_mut(&allocation_handle)
            && image
                .allocation
                .is_some_and(|allocation| native.allocation.handle == allocation.handle)
        {
            native.bound_texture = None;
        }
        self.destroy_native_image(&image);
        Ok(())
    }

    fn create_texture_view(
        &self,
        handle: TextureViewHandle,
        desc: &TextureViewDesc,
        format: TextureFormat,
    ) -> Result<(), RhiError> {
        let raw_image = self
            .images
            .lock()
            .get(&desc.texture)
            .map(|image| image.raw)
            .ok_or(RhiError::InvalidHandle("texture"))?;
        let view_type = vk_view_type(desc.view_type)?;
        let vk_format = vk_format(format)?;
        let create_info = VkImageViewCreateInfo {
            s_type: VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            image: raw_image,
            view_type,
            format: vk_format,
            components: VkComponentMapping {
                r: VK_COMPONENT_SWIZZLE_IDENTITY,
                g: VK_COMPONENT_SWIZZLE_IDENTITY,
                b: VK_COMPONENT_SWIZZLE_IDENTITY,
                a: VK_COMPONENT_SWIZZLE_IDENTITY,
            },
            subresource_range: VkImageSubresourceRange {
                aspect_mask: vk_image_aspect(desc.aspect),
                base_mip_level: desc.base_mip_level,
                level_count: desc.mip_level_count,
                base_array_layer: desc.base_array_layer,
                layer_count: desc.array_layer_count,
            },
        };
        let mut raw_view: VkImageView = Default::default();
        // SAFETY: device and image are valid, the descriptor references live
        // locals, and the output pointer is valid.
        let result = unsafe {
            (self.create_image_view)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw_view,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateImageView failed with VkResult {result}"
            )));
        }
        let mut views = self.image_views.lock();
        views.insert(handle, NativeImageView { raw: raw_view });
        Ok(())
    }

    fn destroy_texture_view(&self, handle: TextureViewHandle) -> Result<(), RhiError> {
        let mut views = self.image_views.lock();
        let view = views
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("texture view"))?;
        drop(views);
        // SAFETY: view was created by this device and is no longer owned.
        unsafe {
            (self.destroy_image_view_fn)(self.raw_device, view.raw, std::ptr::null());
        }
        Ok(())
    }

    fn create_sampler(&self, handle: SamplerHandle, desc: &SamplerDesc) -> Result<(), RhiError> {
        let anisotropy_enabled = desc.max_anisotropy > 1;
        if anisotropy_enabled && !self.has_core_feature(19) {
            return Err(RhiError::UnsupportedFeature {
                feature: "sampler anisotropy",
            });
        }
        let compare_enabled = desc.compare.is_some();
        let create_info = VkSamplerCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            mag_filter: vk_filter(desc.mag_filter),
            min_filter: vk_filter(desc.min_filter),
            mipmap_mode: vk_mipmap_mode(desc.mipmap_filter),
            address_mode_u: vk_address_mode(desc.address_u),
            address_mode_v: vk_address_mode(desc.address_v),
            address_mode_w: vk_address_mode(desc.address_w),
            mip_lod_bias: 0.0,
            anisotropy_enable: u32::from(anisotropy_enabled),
            max_anisotropy: if anisotropy_enabled {
                f32::from(desc.max_anisotropy)
            } else {
                1.0
            },
            compare_enable: u32::from(compare_enabled),
            compare_op: desc.compare.map_or(VK_COMPARE_OP_ALWAYS, vk_compare_op),
            min_lod: desc.lod_min_clamp,
            max_lod: desc.lod_max_clamp,
            border_color: vk_border_color(desc.border_color),
            unnormalized_coordinates: 0,
        };
        let mut raw_sampler: VkSampler = Default::default();
        // SAFETY: device is valid, the descriptor references a live local,
        // and the output pointer is valid.
        let result = unsafe {
            (self.create_sampler_fn)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw_sampler,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateSampler failed with VkResult {result}"
            )));
        }
        let mut samplers = self.samplers.lock();
        samplers.insert(handle, NativeSampler { raw: raw_sampler });
        Ok(())
    }

    fn destroy_sampler(&self, handle: SamplerHandle) -> Result<(), RhiError> {
        let mut samplers = self.samplers.lock();
        let sampler = samplers
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("sampler"))?;
        drop(samplers);
        // SAFETY: sampler was created by this device and is no longer owned.
        unsafe {
            (self.destroy_sampler_fn)(self.raw_device, sampler.raw, std::ptr::null());
        }
        Ok(())
    }

    fn create_command_pool(
        &self,
        handle: CommandPoolHandle,
        desc: &CommandPoolDesc,
    ) -> Result<(), RhiError> {
        if !queue_kind_supported(self.queue_family_flags, desc.queue) {
            return Err(RhiError::UnsupportedQueue(desc.queue));
        }
        let create_info = VkCommandPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            queue_family_index: self.queue_family_index,
        };
        let mut raw_pool: VkCommandPool = Default::default();
        // SAFETY: device is valid, descriptor points to a live local, and the
        // output handle pointer is valid.
        let result = unsafe {
            (self.create_command_pool_fn)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw_pool,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateCommandPool failed with VkResult {result}"
            )));
        }
        let mut pools = self.command_pools.lock();
        pools.insert(handle, NativeCommandPool { raw: raw_pool });
        Ok(())
    }

    fn destroy_command_pool(&self, handle: CommandPoolHandle) -> Result<(), RhiError> {
        let mut pools = self.command_pools.lock();
        let pool = pools
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("command pool"))?;
        drop(pools);
        let mut lists = self.command_lists.lock();
        lists.retain(|_, list| list.pool_handle != handle);
        // SAFETY: pool was created by this device and all of its command
        // buffers are no longer used.
        unsafe {
            (self.destroy_command_pool_fn)(self.raw_device, pool.raw, std::ptr::null());
        }
        Ok(())
    }

    fn reset_command_pool(&self, handle: CommandPoolHandle) -> Result<(), RhiError> {
        let raw_pool = self
            .command_pools
            .lock()
            .get(&handle)
            .map(|pool| pool.raw)
            .ok_or(RhiError::InvalidHandle("command pool"))?;
        // SAFETY: pool is valid and all command buffers are complete.
        let result = unsafe { (self.reset_command_pool_fn)(self.raw_device, raw_pool, 0) };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkResetCommandPool failed with VkResult {result}"
            )));
        }
        let mut lists = self.command_lists.lock();
        for list in lists.values_mut() {
            if list.pool_handle == handle {
                list.recording = false;
                list.referenced_buffers.clear();
            }
        }
        Ok(())
    }

    fn create_command_list(
        &self,
        handle: CommandListHandle,
        pool: CommandPoolHandle,
    ) -> Result<(), RhiError> {
        let raw_pool = self
            .command_pools
            .lock()
            .get(&pool)
            .map(|pool| pool.raw)
            .ok_or(RhiError::InvalidHandle("command pool"))?;
        let allocate_info = VkCommandBufferAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
            p_next: std::ptr::null(),
            command_pool: raw_pool,
            level: VK_COMMAND_LEVEL_PRIMARY,
            command_buffer_count: 1,
        };
        let mut raw_list: VkCommandBuffer = std::ptr::null_mut();
        // SAFETY: pool is valid, descriptor references a live local, and the
        // output handle pointer is valid.
        let result = unsafe {
            (self.allocate_command_buffers)(self.raw_device, &allocate_info, &mut raw_list)
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkAllocateCommandBuffers failed with VkResult {result}"
            )));
        }
        let mut lists = self.command_lists.lock();
        lists.insert(
            handle,
            NativeCommandList {
                raw: raw_list,
                pool: raw_pool,
                pool_handle: pool,
                recording: false,
                referenced_buffers: Vec::new(),
            },
        );
        Ok(())
    }

    fn destroy_command_list(&self, handle: CommandListHandle) -> Result<(), RhiError> {
        let mut lists = self.command_lists.lock();
        let list = lists
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("command list"))?;
        drop(lists);
        let raw = list.raw;
        // SAFETY: command buffer belongs to the pool and is not recording.
        unsafe {
            (self.free_command_buffers)(self.raw_device, list.pool, 1, &raw);
        }
        Ok(())
    }

    fn begin_command_list(&self, handle: CommandListHandle) -> Result<(), RhiError> {
        let mut lists = self.command_lists.lock();
        let list = lists
            .get_mut(&handle)
            .ok_or(RhiError::InvalidHandle("command list"))?;
        if list.recording {
            return Err(RhiError::CommandListAlreadyUsed);
        }
        let begin_info = VkCommandBufferBeginInfo {
            s_type: VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
            p_next: std::ptr::null(),
            flags: VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT,
            inheritance_info: std::ptr::null(),
        };
        // SAFETY: command buffer is in the initial/executable state and not
        // currently recording.
        let result = unsafe { (self.begin_command_buffer)(list.raw, &begin_info) };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkBeginCommandBuffer failed with VkResult {result}"
            )));
        }
        list.recording = true;
        list.referenced_buffers.clear();
        Ok(())
    }

    fn end_command_list(&self, handle: CommandListHandle) -> Result<(), RhiError> {
        let mut lists = self.command_lists.lock();
        let list = lists
            .get_mut(&handle)
            .ok_or(RhiError::InvalidHandle("command list"))?;
        if !list.recording {
            return Err(RhiError::CommandListNotRecording);
        }
        // SAFETY: command buffer is currently recording.
        let result = unsafe { (self.end_command_buffer)(list.raw) };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkEndCommandBuffer failed with VkResult {result}"
            )));
        }
        list.recording = false;
        Ok(())
    }

    fn create_fence(
        &self,
        handle: FenceHandle,
        timeline: bool,
        initial_value: u64,
    ) -> Result<(), RhiError> {
        let native = if timeline {
            if !self.timeline_semaphores {
                return Err(RhiError::UnsupportedFeature {
                    feature: "timeline semaphores",
                });
            }
            let type_info = VkSemaphoreTypeCreateInfo {
                s_type: VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
                p_next: std::ptr::null(),
                semaphore_type: VK_SEMAPHORE_TYPE_TIMELINE,
                initial_value,
            };
            let create_info = VkSemaphoreCreateInfo {
                s_type: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
                p_next: (&type_info as *const VkSemaphoreTypeCreateInfo).cast(),
                flags: 0,
            };
            let mut raw: VkSemaphore = Default::default();
            // SAFETY: device is valid and the create info chain is live.
            let result = unsafe {
                (self.create_semaphore_fn)(
                    self.raw_device,
                    &create_info,
                    std::ptr::null(),
                    &mut raw,
                )
            };
            if result != VK_SUCCESS {
                return Err(RhiError::BackendInitFailed(format!(
                    "vkCreateSemaphore(timeline) failed with VkResult {result}"
                )));
            }
            NativeFence::Timeline(raw)
        } else {
            let create_info = VkFenceCreateInfo {
                s_type: VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,
                p_next: std::ptr::null(),
                flags: 0,
            };
            let mut raw: VkFence = Default::default();
            // SAFETY: device is valid and the create info is live.
            let result = unsafe {
                (self.create_fence_fn)(self.raw_device, &create_info, std::ptr::null(), &mut raw)
            };
            if result != VK_SUCCESS {
                return Err(RhiError::BackendInitFailed(format!(
                    "vkCreateFence failed with VkResult {result}"
                )));
            }
            NativeFence::Binary(raw)
        };
        let mut fences = self.fences.lock();
        fences.insert(handle, native);
        Ok(())
    }

    fn destroy_fence(&self, handle: FenceHandle) -> Result<(), RhiError> {
        let mut fences = self.fences.lock();
        let fence = fences
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("fence"))?;
        drop(fences);
        // SAFETY: fence was created by this device and is no longer owned.
        unsafe {
            match fence {
                NativeFence::Binary(raw) => {
                    (self.destroy_fence_fn)(self.raw_device, raw, std::ptr::null());
                }
                NativeFence::Timeline(raw) => {
                    (self.destroy_semaphore_fn)(self.raw_device, raw, std::ptr::null());
                }
            }
        }
        Ok(())
    }

    fn reset_fence(&self, handle: FenceHandle) -> Result<(), RhiError> {
        let raw = match self.fences.lock().get(&handle) {
            Some(NativeFence::Binary(raw)) => *raw,
            Some(NativeFence::Timeline(_)) => {
                return Err(RhiError::InvalidArgument(
                    "timeline fences cannot be reset".to_string(),
                ));
            }
            None => return Err(RhiError::InvalidHandle("fence")),
        };
        // SAFETY: binary fence is valid and not currently waited on.
        let result = unsafe { (self.reset_fences_fn)(self.raw_device, 1, &raw) };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkResetFences failed with VkResult {result}"
            )));
        }
        Ok(())
    }

    fn fence_signaled(&self, handle: FenceHandle) -> Result<bool, RhiError> {
        let fence = self.fence_native(handle)?;
        match fence {
            NativeFence::Binary(raw) => {
                // SAFETY: binary fence belongs to this device.
                let result = unsafe { (self.get_fence_status_fn)(self.raw_device, raw) };
                match result {
                    VK_SUCCESS => Ok(true),
                    VK_NOT_READY => Ok(false),
                    other => Err(RhiError::BackendInitFailed(format!(
                        "vkGetFenceStatus failed with VkResult {other}"
                    ))),
                }
            }
            NativeFence::Timeline(raw) => Ok(self.semaphore_value(raw)? > 0),
        }
    }

    fn fence_value(&self, handle: FenceHandle) -> Result<u64, RhiError> {
        let fence = self.fence_native(handle)?;
        match fence {
            NativeFence::Binary(raw) => {
                // SAFETY: binary fence belongs to this device.
                let result = unsafe { (self.get_fence_status_fn)(self.raw_device, raw) };
                match result {
                    VK_SUCCESS => Ok(1),
                    VK_NOT_READY => Ok(0),
                    other => Err(RhiError::BackendInitFailed(format!(
                        "vkGetFenceStatus failed with VkResult {other}"
                    ))),
                }
            }
            NativeFence::Timeline(raw) => self.semaphore_value(raw),
        }
    }

    fn wait_fence(&self, handle: FenceHandle, value: u64) -> Result<(), RhiError> {
        let fence = self.fence_native(handle)?;
        match fence {
            NativeFence::Binary(raw) => {
                if value > 1 {
                    return Err(RhiError::InvalidArgument(
                        "binary fence wait value must be 0 or 1".to_string(),
                    ));
                }
                if value == 0 {
                    return Ok(());
                }
                // SAFETY: binary fence belongs to this device and may be
                // waited on until signaled.
                let result =
                    unsafe { (self.wait_for_fences_fn)(self.raw_device, 1, &raw, 1, u64::MAX) };
                if result == VK_SUCCESS {
                    Ok(())
                } else {
                    Err(RhiError::BackendInitFailed(format!(
                        "vkWaitForFences failed with VkResult {result}"
                    )))
                }
            }
            NativeFence::Timeline(raw) => {
                let Some(wait_semaphores) = self.wait_semaphores_fn else {
                    return Err(RhiError::UnsupportedFeature {
                        feature: "timeline semaphores",
                    });
                };
                let wait_info = VkSemaphoreWaitInfo {
                    s_type: VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
                    p_next: std::ptr::null(),
                    flags: 0,
                    semaphore_count: 1,
                    semaphores: &raw,
                    values: &value,
                };
                // SAFETY: timeline semaphore belongs to this device.
                let result = unsafe { wait_semaphores(self.raw_device, &wait_info, u64::MAX) };
                if result == VK_SUCCESS {
                    Ok(())
                } else {
                    Err(RhiError::BackendInitFailed(format!(
                        "vkWaitSemaphores failed with VkResult {result}"
                    )))
                }
            }
        }
    }

    fn submit(&self, info: &SubmitInfo) -> Result<(), RhiError> {
        let (raw_queue, queue_kind) = {
            let queues = self.queues.lock();
            let queue = queues
                .get(&info.queue)
                .ok_or(RhiError::InvalidHandle("queue"))?;
            (queue.raw, queue.kind)
        };
        let mut command_buffers = Vec::with_capacity(info.command_lists.len());
        {
            let lists = self.command_lists.lock();
            for &handle in &info.command_lists {
                let list = lists
                    .get(&handle)
                    .ok_or(RhiError::InvalidHandle("command list"))?;
                if list.recording {
                    return Err(RhiError::InvalidArgument(
                        "command list is still recording".to_string(),
                    ));
                }
                command_buffers.push(list.raw);
            }
        }

        let mut wait_semaphores: Vec<VkSemaphore> = Vec::new();
        let mut wait_values: Vec<u64> = Vec::new();
        let mut wait_stages: Vec<u32> = Vec::new();
        let mut signal_semaphores: Vec<VkSemaphore> = Vec::new();
        let mut signal_values: Vec<u64> = Vec::new();
        let mut binary_fence: Option<VkFence> = None;
        let mut has_timeline_sync = false;
        {
            let fences = self.fences.lock();
            for wait in &info.waits {
                let fence = fences
                    .get(&wait.fence)
                    .ok_or(RhiError::InvalidHandle("fence"))?;
                match fence {
                    NativeFence::Timeline(raw) => {
                        has_timeline_sync = true;
                        wait_semaphores.push(*raw);
                        wait_values.push(wait.value);
                        wait_stages.push(VK_PIPELINE_STAGE_ALL_COMMANDS_BIT);
                    }
                    NativeFence::Binary(_) => {
                        return Err(RhiError::InvalidArgument(
                            "Vulkan queue waits require timeline fences".to_string(),
                        ));
                    }
                }
            }
            if let Some(signal) = info.signal {
                let fence = fences
                    .get(&signal.fence)
                    .ok_or(RhiError::InvalidHandle("fence"))?;
                match fence {
                    NativeFence::Binary(raw) => {
                        if signal.value != 1 {
                            return Err(RhiError::InvalidArgument(
                                "binary fence signal value must be 1".to_string(),
                            ));
                        }
                        binary_fence = Some(*raw);
                    }
                    NativeFence::Timeline(raw) => {
                        has_timeline_sync = true;
                        signal_semaphores.push(*raw);
                        signal_values.push(signal.value);
                    }
                }
            }
        }

        let mut explicit_wait_restore: Option<(SwapchainHandle, VkSemaphore)> = None;
        let mut explicit_signal_mark: Option<(SwapchainHandle, u32)> = None;
        let mut legacy_waits: Vec<(SwapchainHandle, VkSemaphore)> = Vec::new();
        if let Some(presentation) = info.presentation {
            let mut swapchains = self.swapchains.lock();
            let native = swapchains
                .get_mut(&presentation.swapchain)
                .ok_or(RhiError::InvalidHandle("swapchain"))?;
            let image_index = native.acquired_image.ok_or_else(|| {
                RhiError::InvalidArgument(
                    "presentation submission requires a backend-acquired swapchain image"
                        .to_string(),
                )
            })?;
            if presentation.wait_for_acquire && native.acquire_semaphore_pending.is_none() {
                return Err(RhiError::InvalidArgument(
                    "swapchain acquire synchronization has already been consumed".to_string(),
                ));
            }
            if presentation.signal_present_ready && native.render_finished_pending.is_some() {
                return Err(RhiError::InvalidArgument(
                    "presentation readiness has already been signaled for the acquired image"
                        .to_string(),
                ));
            }
            let signal_semaphore = if presentation.signal_present_ready {
                Some(
                    *native
                        .render_finished_semaphores
                        .get(image_index as usize)
                        .ok_or_else(|| {
                            RhiError::InvalidArgument(
                                "acquired swapchain image index is out of range".to_string(),
                            )
                        })?,
                )
            } else {
                None
            };
            if presentation.wait_for_acquire {
                let semaphore = native
                    .acquire_semaphore_pending
                    .take()
                    .expect("validated acquire semaphore may be consumed");
                wait_semaphores.push(semaphore);
                wait_values.push(0);
                wait_stages.push(VK_PIPELINE_STAGE_ALL_COMMANDS_BIT);
                explicit_wait_restore = Some((presentation.swapchain, semaphore));
            }
            if let Some(semaphore) = signal_semaphore {
                signal_semaphores.push(semaphore);
                signal_values.push(0);
                explicit_signal_mark = Some((presentation.swapchain, image_index));
            }
        } else if queue_kind == QueueKind::Graphics {
            // Legacy compatibility: a graphics submission without explicit
            // presentation synchronization still waits for any acquired
            // swapchain image availability.
            let mut swapchains = self.swapchains.lock();
            for (handle, native) in swapchains.iter_mut() {
                if let Some(semaphore) = native.acquire_semaphore_pending.take() {
                    wait_semaphores.push(semaphore);
                    wait_values.push(0);
                    wait_stages.push(VK_PIPELINE_STAGE_ALL_COMMANDS_BIT);
                    legacy_waits.push((*handle, semaphore));
                }
            }
        }

        let timeline_info = VkTimelineSemaphoreSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            p_next: std::ptr::null(),
            wait_semaphore_value_count: wait_values.len() as u32,
            wait_semaphore_values: if wait_values.is_empty() {
                std::ptr::null()
            } else {
                wait_values.as_ptr()
            },
            signal_semaphore_value_count: signal_values.len() as u32,
            signal_semaphore_values: if signal_values.is_empty() {
                std::ptr::null()
            } else {
                signal_values.as_ptr()
            },
        };
        let use_timeline_info = has_timeline_sync;
        let submit_info = VkSubmitInfo {
            s_type: VK_STRUCTURE_TYPE_SUBMIT_INFO,
            p_next: if use_timeline_info {
                (&timeline_info as *const VkTimelineSemaphoreSubmitInfo).cast()
            } else {
                std::ptr::null()
            },
            wait_semaphore_count: wait_semaphores.len() as u32,
            wait_semaphores: if wait_semaphores.is_empty() {
                std::ptr::null()
            } else {
                wait_semaphores.as_ptr()
            },
            wait_dst_stage_mask: if wait_stages.is_empty() {
                std::ptr::null()
            } else {
                wait_stages.as_ptr()
            },
            command_buffer_count: command_buffers.len() as u32,
            command_buffers: if command_buffers.is_empty() {
                std::ptr::null()
            } else {
                command_buffers.as_ptr()
            },
            signal_semaphore_count: signal_semaphores.len() as u32,
            signal_semaphores: if signal_semaphores.is_empty() {
                std::ptr::null()
            } else {
                signal_semaphores.as_ptr()
            },
        };
        let fence_handle: VkFence = binary_fence.unwrap_or_default();
        // SAFETY: queue, command buffers, semaphores, and fences were
        // validated above and are all owned by this device.
        let result = unsafe { (self.queue_submit_fn)(raw_queue, 1, &submit_info, fence_handle) };
        if result != VK_SUCCESS {
            let mut swapchains = self.swapchains.lock();
            if let Some((handle, semaphore)) = explicit_wait_restore.take()
                && let Some(native) = swapchains.get_mut(&handle)
            {
                native.acquire_semaphore_pending = Some(semaphore);
            }
            for (handle, semaphore) in legacy_waits.drain(..) {
                if let Some(native) = swapchains.get_mut(&handle) {
                    native.acquire_semaphore_pending = Some(semaphore);
                }
            }
            return Err(RhiError::BackendInitFailed(format!(
                "vkQueueSubmit failed with VkResult {result}"
            )));
        }
        {
            let mut swapchains = self.swapchains.lock();
            if let Some((handle, _)) = explicit_wait_restore.take()
                && let Some(native) = swapchains.get_mut(&handle)
            {
                native.acquired_used_by_submit = true;
            }
            for (handle, _) in legacy_waits.drain(..) {
                if let Some(native) = swapchains.get_mut(&handle) {
                    native.acquired_used_by_submit = true;
                }
            }
            if let Some((handle, image_index)) = explicit_signal_mark.take()
                && let Some(native) = swapchains.get_mut(&handle)
            {
                native.render_finished_pending = Some(image_index);
                native.acquired_used_by_submit = true;
            }
        }
        Ok(())
    }

    fn create_render_pass(
        &self,
        handle: RenderPassHandle,
        desc: &RenderPassDesc,
    ) -> Result<(), RhiError> {
        if desc.subpass_count == 0 {
            return Err(RhiError::InvalidArgument(
                "render pass must declare at least one subpass".to_string(),
            ));
        }
        let color_count = desc.color_attachments.len();
        let depth_count = usize::from(desc.depth_stencil.is_some());
        let bindings = (0..desc.subpass_count)
            .map(|subpass| {
                desc.effective_subpass_bindings(subpass).ok_or_else(|| {
                    RhiError::InvalidArgument(format!(
                        "render pass subpass {subpass} has no attachment bindings"
                    ))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let depth_resolve_spec = desc.depth_stencil.and_then(|depth| {
            depth.resolve_format.map(|format| {
                (
                    format,
                    depth.depth_resolve_mode,
                    depth.stencil_resolve_mode,
                    depth.format.has_stencil(),
                )
            })
        });
        let mut attachments: Vec<VkAttachmentDescription> = Vec::new();
        for (index, color) in desc.color_attachments.iter().enumerate() {
            let mut first_layout = None;
            let mut final_layout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
            for binding in &bindings {
                let is_color = binding.color_attachments.contains(&(index as u32));
                let is_input = binding.input_attachments.contains(&(index as u32));
                if is_color {
                    first_layout.get_or_insert(VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
                    final_layout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
                } else if is_input {
                    first_layout.get_or_insert(VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL);
                    final_layout = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
                }
            }
            attachments.push(VkAttachmentDescription {
                flags: 0,
                format: vk_format(color.format)?,
                samples: vk_sample_count(color.sample_count)?,
                load_op: vk_load_op(color.load_op),
                store_op: vk_store_op(color.store_op),
                stencil_load_op: VK_ATTACHMENT_LOAD_OP_DONT_CARE,
                stencil_store_op: VK_ATTACHMENT_STORE_OP_DONT_CARE,
                initial_layout: first_layout.unwrap_or(VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL),
                final_layout,
            });
        }
        if let Some(depth) = &desc.depth_stencil {
            attachments.push(VkAttachmentDescription {
                flags: 0,
                format: vk_format(depth.format)?,
                samples: vk_sample_count(depth.sample_count)?,
                load_op: vk_load_op(depth.load_op),
                store_op: vk_store_op(depth.store_op),
                stencil_load_op: depth
                    .stencil_load_op
                    .map_or(VK_ATTACHMENT_LOAD_OP_DONT_CARE, vk_load_op),
                stencil_store_op: depth
                    .stencil_store_op
                    .map_or(VK_ATTACHMENT_STORE_OP_DONT_CARE, vk_store_op),
                initial_layout: VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                final_layout: VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            });
        }
        for input in &desc.input_attachments {
            let input_layout = if input.format.is_depth_stencil() {
                VK_IMAGE_LAYOUT_DEPTH_STENCIL_READ_ONLY_OPTIMAL
            } else {
                VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
            };
            attachments.push(VkAttachmentDescription {
                flags: 0,
                format: vk_format(input.format)?,
                samples: vk_sample_count(input.sample_count)?,
                load_op: VK_ATTACHMENT_LOAD_OP_LOAD,
                store_op: VK_ATTACHMENT_STORE_OP_DONT_CARE,
                stencil_load_op: VK_ATTACHMENT_LOAD_OP_DONT_CARE,
                stencil_store_op: VK_ATTACHMENT_STORE_OP_DONT_CARE,
                initial_layout: input_layout,
                final_layout: input_layout,
            });
        }
        let resolve_base = attachments.len();
        let mut resolve_attachment_for_color = vec![None; color_count];
        let resolve_color_indices: Vec<u32> = desc
            .resolve_attachments
            .iter()
            .map(|resolve| resolve.color_attachment)
            .collect();
        for (offset, resolve) in desc.resolve_attachments.iter().enumerate() {
            let color_index = resolve.color_attachment as usize;
            desc.color_attachments.get(color_index).ok_or_else(|| {
                RhiError::InvalidArgument(format!(
                    "resolve attachment targets color attachment {color_index}, but render pass declares {} color attachments",
                    desc.color_attachments.len()
                ))
            })?;
            resolve_attachment_for_color[color_index] = Some((resolve_base + offset) as u32);
            attachments.push(VkAttachmentDescription {
                flags: 0,
                format: vk_format(resolve.format)?,
                samples: vk_sample_count(1)?,
                load_op: VK_ATTACHMENT_LOAD_OP_DONT_CARE,
                store_op: VK_ATTACHMENT_STORE_OP_STORE,
                stencil_load_op: VK_ATTACHMENT_LOAD_OP_DONT_CARE,
                stencil_store_op: VK_ATTACHMENT_STORE_OP_DONT_CARE,
                initial_layout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                final_layout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
            });
        }
        let depth_resolve_attachment = if let Some((format, _, _, _)) = depth_resolve_spec {
            let index = attachments.len() as u32;
            attachments.push(VkAttachmentDescription {
                flags: 0,
                format: vk_format(format)?,
                samples: vk_sample_count(1)?,
                load_op: VK_ATTACHMENT_LOAD_OP_DONT_CARE,
                store_op: VK_ATTACHMENT_STORE_OP_STORE,
                stencil_load_op: VK_ATTACHMENT_LOAD_OP_DONT_CARE,
                stencil_store_op: VK_ATTACHMENT_STORE_OP_DONT_CARE,
                initial_layout: VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                final_layout: VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            });
            Some(index)
        } else {
            None
        };
        struct SubpassRefs {
            color_refs: Vec<VkAttachmentReference>,
            resolve_refs: Vec<VkAttachmentReference>,
            input_refs: Vec<VkAttachmentReference>,
            depth_ref: Option<VkAttachmentReference>,
            preserve_refs: Vec<u32>,
            depth_resolve_active: bool,
        }
        let subpass_refs: Vec<SubpassRefs> = bindings
            .iter()
            .map(|binding| {
                let color_refs = binding
                    .color_attachments
                    .iter()
                    .map(|&color| VkAttachmentReference {
                        attachment: color,
                        layout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                    })
                    .collect::<Vec<_>>();
                let resolve_refs = if binding.resolve_attachments {
                    let refs = binding
                        .color_attachments
                        .iter()
                        .map(|&color| {
                            match resolve_attachment_for_color
                                .get(color as usize)
                                .copied()
                                .flatten()
                            {
                                Some(attachment) => VkAttachmentReference {
                                    attachment,
                                    layout: VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                                },
                                None => VkAttachmentReference {
                                    attachment: VK_ATTACHMENT_UNUSED,
                                    layout: VK_IMAGE_LAYOUT_UNDEFINED,
                                },
                            }
                        })
                        .collect::<Vec<_>>();
                    if refs
                        .iter()
                        .any(|reference| reference.attachment != VK_ATTACHMENT_UNUSED)
                    {
                        refs
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                let input_refs = binding
                    .input_attachments
                    .iter()
                    .map(|&input| {
                        let input_index = input as usize;
                        let is_depth_input = (depth_count != 0 && input_index == color_count)
                            || (input_index >= color_count + depth_count
                                && desc
                                    .input_attachments
                                    .get(input_index - color_count - depth_count)
                                    .is_some_and(|attachment| {
                                        attachment.format.is_depth_stencil()
                                    }));
                        VkAttachmentReference {
                            attachment: input,
                            layout: if is_depth_input {
                                VK_IMAGE_LAYOUT_DEPTH_STENCIL_READ_ONLY_OPTIMAL
                            } else {
                                VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL
                            },
                        }
                    })
                    .collect::<Vec<_>>();
                let depth_ref = binding.depth_stencil.then_some(VkAttachmentReference {
                    attachment: color_count as u32,
                    layout: VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                });
                SubpassRefs {
                    color_refs,
                    resolve_refs,
                    input_refs,
                    depth_ref,
                    preserve_refs: binding.preserve_attachments.clone(),
                    depth_resolve_active: depth_resolve_attachment.is_some()
                        && binding.depth_stencil
                        && binding.resolve_attachments,
                }
            })
            .collect();
        let dependencies: Vec<VkSubpassDependency> = desc
            .subpass_dependencies
            .iter()
            .map(|dependency| VkSubpassDependency {
                src_subpass: match dependency.src_subpass {
                    SubpassDependencyEndpoint::External => VK_SUBPASS_EXTERNAL,
                    SubpassDependencyEndpoint::Subpass(index) => index,
                },
                dst_subpass: match dependency.dst_subpass {
                    SubpassDependencyEndpoint::External => VK_SUBPASS_EXTERNAL,
                    SubpassDependencyEndpoint::Subpass(index) => index,
                },
                src_stage_mask: vk_pipeline_stage(dependency.src_stage),
                dst_stage_mask: vk_pipeline_stage(dependency.dst_stage),
                src_access_mask: vk_access_flags(dependency.src_access),
                dst_access_mask: vk_access_flags(dependency.dst_access),
                dependency_flags: if dependency.region.is_some() {
                    VK_DEPENDENCY_BY_REGION_BIT
                } else {
                    0
                },
            })
            .collect();
        let mut raw_pass: VkRenderPass = Default::default();
        let result = if let Some((_, depth_mode, stencil_mode, has_stencil)) = depth_resolve_spec {
            let Some(create_render_pass2) = self.create_render_pass2_fn else {
                return Err(RhiError::UnsupportedFeature {
                    feature: "Vulkan depth/stencil resolve render passes",
                });
            };
            let Some(depth_attachment) = depth_resolve_attachment else {
                return Err(RhiError::InvalidArgument(
                    "depth resolve attachment index is missing".to_string(),
                ));
            };
            let attachments2: Vec<VkAttachmentDescription2> = attachments
                .iter()
                .map(|attachment| VkAttachmentDescription2 {
                    s_type: VK_STRUCTURE_TYPE_ATTACHMENT_DESCRIPTION_2,
                    p_next: std::ptr::null(),
                    flags: attachment.flags,
                    format: attachment.format,
                    samples: attachment.samples,
                    load_op: attachment.load_op,
                    store_op: attachment.store_op,
                    stencil_load_op: attachment.stencil_load_op,
                    stencil_store_op: attachment.stencil_store_op,
                    initial_layout: attachment.initial_layout,
                    final_layout: attachment.final_layout,
                })
                .collect();
            struct SubpassV2Refs {
                color_refs: Vec<VkAttachmentReference2>,
                resolve_refs: Vec<VkAttachmentReference2>,
                input_refs: Vec<VkAttachmentReference2>,
                depth_ref: Option<VkAttachmentReference2>,
                preserve_refs: Vec<u32>,
            }
            fn map_ref(reference: &VkAttachmentReference) -> VkAttachmentReference2 {
                VkAttachmentReference2 {
                    s_type: VK_STRUCTURE_TYPE_ATTACHMENT_REFERENCE_2,
                    p_next: std::ptr::null(),
                    attachment: reference.attachment,
                    layout: reference.layout,
                    aspect_mask: 0,
                }
            }
            let subpass_v2: Vec<SubpassV2Refs> = subpass_refs
                .iter()
                .map(|refs| SubpassV2Refs {
                    color_refs: refs.color_refs.iter().map(map_ref).collect(),
                    resolve_refs: refs.resolve_refs.iter().map(map_ref).collect(),
                    input_refs: refs.input_refs.iter().map(map_ref).collect(),
                    depth_ref: refs.depth_ref.as_ref().map(map_ref),
                    preserve_refs: refs.preserve_refs.clone(),
                })
                .collect();
            let depth_resolve_ref = VkAttachmentReference2 {
                s_type: VK_STRUCTURE_TYPE_ATTACHMENT_REFERENCE_2,
                p_next: std::ptr::null(),
                attachment: depth_attachment,
                layout: VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                aspect_mask: if has_stencil {
                    VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT
                } else {
                    VK_IMAGE_ASPECT_DEPTH_BIT
                },
            };
            let mut resolve_infos: Vec<VkSubpassDescriptionDepthStencilResolve> = subpass_refs
                .iter()
                .map(|refs| VkSubpassDescriptionDepthStencilResolve {
                    s_type: VK_STRUCTURE_TYPE_SUBPASS_DESCRIPTION_DEPTH_STENCIL_RESOLVE,
                    p_next: std::ptr::null(),
                    depth_resolve_mode: if refs.depth_resolve_active {
                        resolve_mode_to_vk(depth_mode)
                    } else {
                        VK_RESOLVE_MODE_NONE
                    },
                    stencil_resolve_mode: if refs.depth_resolve_active && has_stencil {
                        resolve_mode_to_vk(stencil_mode)
                    } else {
                        VK_RESOLVE_MODE_NONE
                    },
                    p_depth_stencil_resolve_attachment: if refs.depth_resolve_active {
                        &depth_resolve_ref
                    } else {
                        std::ptr::null()
                    },
                })
                .collect();
            for (index, refs) in subpass_refs.iter().enumerate() {
                if refs.depth_resolve_active {
                    resolve_infos[index].p_depth_stencil_resolve_attachment = &depth_resolve_ref;
                }
            }
            let subpasses2: Vec<VkSubpassDescription2> = subpass_refs
                .iter()
                .zip(subpass_v2.iter())
                .enumerate()
                .map(|(index, (refs, refs2))| VkSubpassDescription2 {
                    s_type: VK_STRUCTURE_TYPE_SUBPASS_DESCRIPTION_2,
                    p_next: if refs.depth_resolve_active {
                        (&resolve_infos[index] as *const VkSubpassDescriptionDepthStencilResolve)
                            .cast()
                    } else {
                        std::ptr::null()
                    },
                    flags: 0,
                    pipeline_bind_point: VK_PIPELINE_BIND_POINT_GRAPHICS,
                    view_mask: 0,
                    input_attachment_count: refs2.input_refs.len() as u32,
                    p_input_attachments: if refs2.input_refs.is_empty() {
                        std::ptr::null()
                    } else {
                        refs2.input_refs.as_ptr()
                    },
                    color_attachment_count: refs2.color_refs.len() as u32,
                    p_color_attachments: if refs2.color_refs.is_empty() {
                        std::ptr::null()
                    } else {
                        refs2.color_refs.as_ptr()
                    },
                    p_resolve_attachments: if refs2.resolve_refs.is_empty() {
                        std::ptr::null()
                    } else {
                        refs2.resolve_refs.as_ptr()
                    },
                    p_depth_stencil_attachment: match &refs2.depth_ref {
                        Some(reference) => reference as *const VkAttachmentReference2,
                        None => std::ptr::null(),
                    },
                    preserve_attachment_count: refs2.preserve_refs.len() as u32,
                    p_preserve_attachments: if refs2.preserve_refs.is_empty() {
                        std::ptr::null()
                    } else {
                        refs2.preserve_refs.as_ptr()
                    },
                })
                .collect();
            let dependencies2: Vec<VkSubpassDependency2> = dependencies
                .iter()
                .map(|dependency| VkSubpassDependency2 {
                    s_type: VK_STRUCTURE_TYPE_SUBPASS_DEPENDENCY_2,
                    p_next: std::ptr::null(),
                    src_subpass: dependency.src_subpass,
                    dst_subpass: dependency.dst_subpass,
                    src_stage_mask: dependency.src_stage_mask,
                    dst_stage_mask: dependency.dst_stage_mask,
                    src_access_mask: dependency.src_access_mask,
                    dst_access_mask: dependency.dst_access_mask,
                    dependency_flags: dependency.dependency_flags,
                    view_offset: 0,
                })
                .collect();
            let create_info = VkRenderPassCreateInfo2 {
                s_type: VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO_2,
                p_next: std::ptr::null(),
                flags: 0,
                attachment_count: attachments2.len() as u32,
                attachments: attachments2.as_ptr(),
                subpass_count: subpasses2.len() as u32,
                subpasses: subpasses2.as_ptr(),
                dependency_count: dependencies2.len() as u32,
                dependencies: if dependencies2.is_empty() {
                    std::ptr::null()
                } else {
                    dependencies2.as_ptr()
                },
                correlated_view_mask_count: 0,
                correlated_view_masks: std::ptr::null(),
            };
            // SAFETY: device is valid and the descriptor references live locals.
            unsafe {
                create_render_pass2(
                    self.raw_device,
                    &create_info,
                    std::ptr::null(),
                    &mut raw_pass,
                )
            }
        } else {
            let subpasses: Vec<VkSubpassDescription> = subpass_refs
                .iter()
                .map(|refs| VkSubpassDescription {
                    flags: 0,
                    pipeline_bind_point: VK_PIPELINE_BIND_POINT_GRAPHICS,
                    input_attachment_count: refs.input_refs.len() as u32,
                    p_input_attachments: if refs.input_refs.is_empty() {
                        std::ptr::null()
                    } else {
                        refs.input_refs.as_ptr()
                    },
                    color_attachment_count: refs.color_refs.len() as u32,
                    p_color_attachments: if refs.color_refs.is_empty() {
                        std::ptr::null()
                    } else {
                        refs.color_refs.as_ptr()
                    },
                    p_resolve_attachments: if refs.resolve_refs.is_empty() {
                        std::ptr::null()
                    } else {
                        refs.resolve_refs.as_ptr()
                    },
                    p_depth_stencil_attachment: match &refs.depth_ref {
                        Some(reference) => reference as *const VkAttachmentReference,
                        None => std::ptr::null(),
                    },
                    preserve_attachment_count: refs.preserve_refs.len() as u32,
                    p_preserve_attachments: if refs.preserve_refs.is_empty() {
                        std::ptr::null()
                    } else {
                        refs.preserve_refs.as_ptr()
                    },
                })
                .collect();
            let create_info = VkRenderPassCreateInfo {
                s_type: VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
                p_next: std::ptr::null(),
                flags: 0,
                attachment_count: attachments.len() as u32,
                attachments: attachments.as_ptr(),
                subpass_count: subpasses.len() as u32,
                subpasses: subpasses.as_ptr(),
                dependency_count: dependencies.len() as u32,
                dependencies: if dependencies.is_empty() {
                    std::ptr::null()
                } else {
                    dependencies.as_ptr()
                },
            };
            // SAFETY: device is valid and the descriptor references live locals.
            unsafe {
                (self.create_render_pass_fn)(
                    self.raw_device,
                    &create_info,
                    std::ptr::null(),
                    &mut raw_pass,
                )
            }
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateRenderPass failed with VkResult {result}"
            )));
        }
        let mut passes = self.render_passes.lock();
        passes.insert(
            handle,
            NativeRenderPass {
                raw: raw_pass,
                color_count,
                has_depth: depth_count != 0,
                has_depth_resolve: depth_resolve_attachment.is_some(),
                resolve_color_indices,
            },
        );
        Ok(())
    }

    fn destroy_render_pass(&self, handle: RenderPassHandle) -> Result<(), RhiError> {
        let mut passes = self.render_passes.lock();
        let pass = passes
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("render pass"))?;
        drop(passes);
        // SAFETY: render pass was created by this device and is no longer referenced.
        unsafe {
            (self.destroy_render_pass_fn)(self.raw_device, pass.raw, std::ptr::null());
        }
        Ok(())
    }

    fn create_framebuffer(
        &self,
        handle: FramebufferHandle,
        desc: &FramebufferDesc,
    ) -> Result<(), RhiError> {
        if desc
            .input_attachments
            .iter()
            .any(|attachment| attachment.resolve_view.is_some())
        {
            return Err(RhiError::UnsupportedFeature {
                feature: "Vulkan input render pass resolve attachments",
            });
        }
        let (raw_pass, resolve_color_indices, has_depth_resolve) = self
            .render_passes
            .lock()
            .get(&desc.render_pass)
            .map(|pass| {
                (
                    pass.raw,
                    pass.resolve_color_indices.clone(),
                    pass.has_depth_resolve,
                )
            })
            .ok_or(RhiError::InvalidHandle("render pass"))?;
        if desc
            .depth_stencil
            .is_some_and(|attachment| attachment.resolve_view.is_some())
            != has_depth_resolve
        {
            return Err(RhiError::InvalidArgument(
                "framebuffer depth resolve view presence does not match render pass".to_string(),
            ));
        }
        let mut views: Vec<VkImageView> = Vec::new();
        {
            let all_views = self.image_views.lock();
            let mut push_view = |view: TextureViewHandle| -> Result<(), RhiError> {
                let raw = all_views
                    .get(&view)
                    .map(|entry| entry.raw)
                    .ok_or(RhiError::InvalidHandle("texture view"))?;
                views.push(raw);
                Ok(())
            };
            for attachment in &desc.color_attachments {
                push_view(attachment.view)?;
            }
            if let Some(depth) = &desc.depth_stencil {
                push_view(depth.view)?;
            }
            for attachment in &desc.input_attachments {
                push_view(attachment.view)?;
            }
            for color_index in &resolve_color_indices {
                let color = desc
                    .color_attachments
                    .get(*color_index as usize)
                    .ok_or_else(|| {
                        RhiError::InvalidArgument(format!(
                            "render pass resolve attachment references missing color attachment {color_index}"
                        ))
                    })?;
                let resolve = color.resolve_view.ok_or_else(|| {
                    RhiError::InvalidArgument(format!(
                        "framebuffer is missing resolve view for color attachment {color_index}"
                    ))
                })?;
                push_view(resolve)?;
            }
            if has_depth_resolve {
                let depth = desc.depth_stencil.ok_or_else(|| {
                    RhiError::InvalidArgument(
                        "render pass declares a depth resolve attachment but framebuffer has no depth/stencil attachment"
                            .to_string(),
                    )
                })?;
                let resolve = depth.resolve_view.ok_or_else(|| {
                    RhiError::InvalidArgument(
                        "framebuffer is missing depth/stencil resolve view".to_string(),
                    )
                })?;
                push_view(resolve)?;
            }
        }
        let create_info = VkFramebufferCreateInfo {
            s_type: VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            render_pass: raw_pass,
            attachment_count: views.len() as u32,
            attachments: views.as_ptr(),
            width: desc.width,
            height: desc.height,
            layers: desc.layers,
        };
        let mut raw_framebuffer: VkFramebuffer = Default::default();
        // SAFETY: device and render pass are valid, views are native views
        // owned by this device, and create_info is live.
        let result = unsafe {
            (self.create_framebuffer_fn)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw_framebuffer,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateFramebuffer failed with VkResult {result}"
            )));
        }
        let mut framebuffers = self.framebuffers.lock();
        framebuffers.insert(
            handle,
            NativeFramebuffer {
                raw: raw_framebuffer,
                render_pass: desc.render_pass,
            },
        );
        Ok(())
    }

    fn destroy_framebuffer(&self, handle: FramebufferHandle) -> Result<(), RhiError> {
        let mut framebuffers = self.framebuffers.lock();
        let framebuffer = framebuffers
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("framebuffer"))?;
        drop(framebuffers);
        // SAFETY: framebuffer was created by this device.
        unsafe {
            (self.destroy_framebuffer_fn)(self.raw_device, framebuffer.raw, std::ptr::null());
        }
        Ok(())
    }

    fn begin_render_pass(
        &self,
        list: CommandListHandle,
        info: &RenderPassBeginInfo,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let (raw_framebuffer, render_pass_handle) = self
            .framebuffers
            .lock()
            .get(&info.framebuffer)
            .map(|framebuffer| (framebuffer.raw, framebuffer.render_pass))
            .ok_or(RhiError::InvalidHandle("framebuffer"))?;
        let (raw_pass, color_count, has_depth) = self
            .render_passes
            .lock()
            .get(&render_pass_handle)
            .map(|pass| (pass.raw, pass.color_count, pass.has_depth))
            .ok_or(RhiError::InvalidHandle("render pass"))?;
        let mut clear_values: Vec<VkClearValue> =
            Vec::with_capacity(color_count + usize::from(has_depth));
        for index in 0..color_count {
            let value = match info.clear_colors.get(index) {
                Some(ClearColorValue::Float(values)) => VkClearValue {
                    color_float32: *values,
                },
                Some(ClearColorValue::Uint(values)) => VkClearValue {
                    color_uint32: *values,
                },
                Some(ClearColorValue::Sint(values)) => VkClearValue {
                    color_int32: *values,
                },
                None => VkClearValue::default(),
            };
            clear_values.push(value);
        }
        if has_depth {
            clear_values.push(match info.clear_depth_stencil {
                Some(depth_stencil) => VkClearValue {
                    depth_stencil: crate::ffi::VkClearDepthStencilValue {
                        depth: depth_stencil.depth,
                        stencil: depth_stencil.stencil,
                    },
                },
                None => VkClearValue::default(),
            });
        }
        let begin_info = VkRenderPassBeginInfo {
            s_type: VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
            p_next: std::ptr::null(),
            render_pass: raw_pass,
            framebuffer: raw_framebuffer,
            render_area: VkRect2D {
                offset: VkOffset2D {
                    x: info.render_area.x,
                    y: info.render_area.y,
                },
                extent: VkExtent2D {
                    width: info.render_area.width,
                    height: info.render_area.height,
                },
            },
            clear_value_count: clear_values.len() as u32,
            clear_values: if clear_values.is_empty() {
                std::ptr::null()
            } else {
                clear_values.as_ptr()
            },
        };
        // SAFETY: command buffer is recording and all objects are live.
        unsafe {
            (self.cmd_begin_render_pass_fn)(raw_cmd, &begin_info, VK_SUBPASS_CONTENTS_INLINE);
        }
        Ok(())
    }

    fn end_render_pass(&self, list: CommandListHandle) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        // SAFETY: command buffer is recording a render pass.
        unsafe {
            (self.cmd_end_render_pass_fn)(raw_cmd);
        }
        Ok(())
    }

    fn next_subpass(&self, list: CommandListHandle) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        // SAFETY: command buffer is recording a render pass with another subpass.
        unsafe {
            (self.cmd_next_subpass_fn)(raw_cmd, VK_SUBPASS_CONTENTS_INLINE);
        }
        Ok(())
    }

    fn record_copy_buffer(
        &self,
        list: CommandListHandle,
        src: BufferHandle,
        dst: BufferHandle,
        offset: u64,
        size: u64,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let src_buffer = self.raw_buffer_handle(src)?;
        let dst_buffer = self.raw_buffer_handle(dst)?;
        self.note_command_buffer_buffer(list, src);
        self.note_command_buffer_buffer(list, dst);
        let region = VkBufferCopy {
            src_offset: offset,
            dst_offset: offset,
            size,
        };
        // SAFETY: command buffer is recording and buffers are live.
        unsafe {
            (self.cmd_copy_buffer_fn)(raw_cmd, src_buffer, dst_buffer, 1, &region);
        }
        Ok(())
    }

    fn record_fill_buffer(
        &self,
        list: CommandListHandle,
        dst: BufferHandle,
        offset: u64,
        size: u64,
        data: u32,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let dst_buffer = self.raw_buffer_handle(dst)?;
        self.note_command_buffer_buffer(list, dst);
        // SAFETY: command buffer is recording and buffer is live.
        unsafe {
            (self.cmd_fill_buffer_fn)(raw_cmd, dst_buffer, offset, size, data);
        }
        Ok(())
    }

    fn record_copy_buffer_to_texture(
        &self,
        list: CommandListHandle,
        copy: &BufferTextureCopy,
        buffer_to_texture: bool,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_buffer = self.raw_buffer_handle(copy.buffer)?;
        self.note_command_buffer_buffer(list, copy.buffer);
        let (raw_image, format) = self.raw_image_handle(copy.texture.texture)?;
        let bytes_per_pixel = format.bytes_per_pixel().max(1);
        if !copy.bytes_per_row.is_multiple_of(bytes_per_pixel) {
            return Err(RhiError::InvalidArgument(format!(
                "bytes_per_row {} is not a multiple of texel size {bytes_per_pixel}",
                copy.bytes_per_row
            )));
        }
        let region = VkBufferImageCopy {
            buffer_offset: copy.buffer_offset,
            buffer_row_length: copy.bytes_per_row / bytes_per_pixel,
            buffer_image_height: copy.rows_per_image,
            image_subresource: VkImageSubresourceLayers {
                aspect_mask: vk_format_aspect_mask(format),
                mip_level: copy.texture.mip_level,
                base_array_layer: copy.texture.array_layer,
                layer_count: 1,
            },
            image_offset: VkOffset3D {
                x: copy.texture.origin.x as i32,
                y: copy.texture.origin.y as i32,
                z: copy.texture.origin.z as i32,
            },
            image_extent: VkExtent3D {
                width: copy.texture.extent.width,
                height: copy.texture.extent.height,
                depth: copy.texture.extent.depth,
            },
        };
        // SAFETY: command buffer is recording and the copy region is valid.
        unsafe {
            if buffer_to_texture {
                (self.cmd_copy_buffer_to_image_fn)(
                    raw_cmd,
                    raw_buffer,
                    raw_image,
                    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                    1,
                    &region,
                );
            } else {
                (self.cmd_copy_image_to_buffer_fn)(
                    raw_cmd,
                    raw_image,
                    VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                    raw_buffer,
                    1,
                    &region,
                );
            }
        }
        Ok(())
    }

    fn record_copy_texture(
        &self,
        list: CommandListHandle,
        copy: &TextureCopy,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let (src_image, src_format) = self.raw_image_handle(copy.src.texture)?;
        let (dst_image, dst_format) = self.raw_image_handle(copy.dst.texture)?;
        let region = VkImageCopy {
            src_subresource: VkImageSubresourceLayers {
                aspect_mask: vk_format_aspect_mask(src_format),
                mip_level: copy.src.mip_level,
                base_array_layer: copy.src.array_layer,
                layer_count: 1,
            },
            src_offset: VkOffset3D {
                x: copy.src.origin.x as i32,
                y: copy.src.origin.y as i32,
                z: copy.src.origin.z as i32,
            },
            dst_subresource: VkImageSubresourceLayers {
                aspect_mask: vk_format_aspect_mask(dst_format),
                mip_level: copy.dst.mip_level,
                base_array_layer: copy.dst.array_layer,
                layer_count: 1,
            },
            dst_offset: VkOffset3D {
                x: copy.dst.origin.x as i32,
                y: copy.dst.origin.y as i32,
                z: copy.dst.origin.z as i32,
            },
            extent: VkExtent3D {
                width: copy.src.extent.width,
                height: copy.src.extent.height,
                depth: copy.src.extent.depth,
            },
        };
        // SAFETY: command buffer is recording and both images are live.
        unsafe {
            (self.cmd_copy_image_fn)(
                raw_cmd,
                src_image,
                VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                dst_image,
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                1,
                &region,
            );
        }
        Ok(())
    }

    fn record_resolve_texture(
        &self,
        list: CommandListHandle,
        resolve: &TextureResolve,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let (src_image, src_format) = self.raw_image_handle(resolve.src.texture)?;
        let (dst_image, dst_format) = self.raw_image_handle(resolve.dst.texture)?;
        let region = VkImageResolve {
            src_subresource: VkImageSubresourceLayers {
                aspect_mask: vk_format_aspect_mask(src_format),
                mip_level: resolve.src.mip_level,
                base_array_layer: resolve.src.array_layer,
                layer_count: 1,
            },
            src_offset: VkOffset3D {
                x: resolve.src.origin.x as i32,
                y: resolve.src.origin.y as i32,
                z: resolve.src.origin.z as i32,
            },
            dst_subresource: VkImageSubresourceLayers {
                aspect_mask: vk_format_aspect_mask(dst_format),
                mip_level: resolve.dst.mip_level,
                base_array_layer: resolve.dst.array_layer,
                layer_count: 1,
            },
            dst_offset: VkOffset3D {
                x: resolve.dst.origin.x as i32,
                y: resolve.dst.origin.y as i32,
                z: resolve.dst.origin.z as i32,
            },
            extent: VkExtent3D {
                width: resolve.src.extent.width,
                height: resolve.src.extent.height,
                depth: resolve.src.extent.depth,
            },
        };
        // SAFETY: command buffer is recording and both images are live.
        unsafe {
            (self.cmd_resolve_image_fn)(
                raw_cmd,
                src_image,
                VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                dst_image,
                VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                1,
                &region,
            );
        }
        Ok(())
    }

    fn record_clear_texture(
        &self,
        list: CommandListHandle,
        clear: &TextureClear,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let (raw_image, format, dimension, width, height, depth_or_layers) = {
            let images = self.images.lock();
            let image = images
                .get(&clear.region.texture)
                .ok_or(RhiError::InvalidHandle("texture"))?;
            (
                image.raw,
                image.format,
                image.dimension,
                image.width,
                image.height,
                image.depth_or_layers,
            )
        };
        let mip = clear.region.mip_level;
        let expected = (
            (width >> mip).max(1),
            (height >> mip).max(1),
            if dimension == TextureDimension::D3 {
                (depth_or_layers >> mip).max(1)
            } else {
                1
            },
        );
        if clear.region.origin.x != 0
            || clear.region.origin.y != 0
            || clear.region.origin.z != 0
            || clear.region.extent.width != expected.0
            || clear.region.extent.height != expected.1
            || clear.region.extent.depth != expected.2
        {
            return Err(RhiError::InvalidArgument(
                "Vulkan partial texture clears are not supported; clear the full subresource"
                    .to_string(),
            ));
        }
        let range = VkImageSubresourceRange {
            aspect_mask: vk_format_aspect_mask(format),
            base_mip_level: clear.region.mip_level,
            level_count: 1,
            base_array_layer: clear.region.array_layer,
            layer_count: 1,
        };
        // SAFETY: command buffer is recording and the image is live.
        unsafe {
            match clear.value {
                TextureClearValue::Color(color) => {
                    let value = match color {
                        ClearColorValue::Float(values) => VkClearColorValue { float32: values },
                        ClearColorValue::Uint(values) => VkClearColorValue { uint32: values },
                        ClearColorValue::Sint(values) => VkClearColorValue { int32: values },
                    };
                    (self.cmd_clear_color_image_fn)(
                        raw_cmd,
                        raw_image,
                        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                        &value,
                        1,
                        &range,
                    );
                }
                TextureClearValue::DepthStencil(value) => {
                    let value = VkClearDepthStencilValue {
                        depth: value.depth,
                        stencil: value.stencil,
                    };
                    (self.cmd_clear_depth_stencil_image_fn)(
                        raw_cmd,
                        raw_image,
                        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                        &value,
                        1,
                        &range,
                    );
                }
            }
        }
        Ok(())
    }

    fn record_barrier(
        &self,
        list: CommandListHandle,
        barriers: &[Barrier],
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let mut memory_barriers: Vec<VkMemoryBarrier> = Vec::new();
        let mut buffer_barriers: Vec<VkBufferMemoryBarrier> = Vec::new();
        let mut image_barriers: Vec<VkImageMemoryBarrier> = Vec::new();
        let mut src_stage_mask = 0u32;
        let mut dst_stage_mask = 0u32;
        for barrier in barriers {
            match barrier {
                Barrier::Global(global) => {
                    src_stage_mask |= vk_pipeline_stage(global.sync_before);
                    dst_stage_mask |= vk_pipeline_stage(global.sync_after);
                    memory_barriers.push(VkMemoryBarrier {
                        s_type: VK_STRUCTURE_TYPE_MEMORY_BARRIER,
                        p_next: std::ptr::null(),
                        src_access_mask: vk_access_flags(global.access_before),
                        dst_access_mask: vk_access_flags(global.access_after),
                    });
                }
                Barrier::Buffer(buffer) => {
                    src_stage_mask |= vk_pipeline_stage(buffer.sync_before);
                    dst_stage_mask |= vk_pipeline_stage(buffer.sync_after);
                    let raw_buffer = self.raw_buffer_handle(buffer.buffer)?;
                    self.note_command_buffer_buffer(list, buffer.buffer);
                    buffer_barriers.push(VkBufferMemoryBarrier {
                        s_type: VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER,
                        p_next: std::ptr::null(),
                        src_access_mask: vk_access_flags(buffer.access_before),
                        dst_access_mask: vk_access_flags(buffer.access_after),
                        src_queue_family_index: VK_QUEUE_FAMILY_IGNORED,
                        dst_queue_family_index: VK_QUEUE_FAMILY_IGNORED,
                        buffer: raw_buffer,
                        offset: buffer.offset,
                        size: buffer.size.unwrap_or(u64::MAX),
                    });
                }
                Barrier::Texture(texture) => {
                    src_stage_mask |= vk_pipeline_stage(texture.sync_before);
                    dst_stage_mask |= vk_pipeline_stage(texture.sync_after);
                    let (raw_image, format) = self.raw_image_handle(texture.texture)?;
                    let mut old_layout = vk_image_layout(texture.layout_before);
                    {
                        let mut images = self.images.lock();
                        if let Some(image) = images.get_mut(&texture.texture)
                            && image.needs_initial_transition
                        {
                            // Swapchain images are created in UNDEFINED layout
                            // by Vulkan even though the core presentation model
                            // starts them at PresentSrc.
                            old_layout = VK_IMAGE_LAYOUT_UNDEFINED;
                            image.needs_initial_transition = false;
                        }
                    }
                    image_barriers.push(VkImageMemoryBarrier {
                        s_type: VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                        p_next: std::ptr::null(),
                        src_access_mask: vk_access_flags(texture.access_before),
                        dst_access_mask: vk_access_flags(texture.access_after),
                        old_layout,
                        new_layout: vk_image_layout(texture.layout_after),
                        src_queue_family_index: VK_QUEUE_FAMILY_IGNORED,
                        dst_queue_family_index: VK_QUEUE_FAMILY_IGNORED,
                        image: raw_image,
                        subresource_range: VkImageSubresourceRange {
                            aspect_mask: vk_format_aspect_mask(format),
                            base_mip_level: texture.range.base_mip_level,
                            level_count: texture.range.mip_level_count,
                            base_array_layer: texture.range.base_array_layer,
                            layer_count: texture.range.array_layer_count,
                        },
                    });
                }
            }
        }
        if src_stage_mask == 0 {
            src_stage_mask = VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT;
        }
        if dst_stage_mask == 0 {
            dst_stage_mask = VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT;
        }
        // SAFETY: command buffer is recording, and all pointed-to arrays and
        // native objects remain alive for the duration of the call.
        unsafe {
            (self.cmd_pipeline_barrier_fn)(
                raw_cmd,
                src_stage_mask,
                dst_stage_mask,
                0,
                memory_barriers.len() as u32,
                if memory_barriers.is_empty() {
                    std::ptr::null()
                } else {
                    memory_barriers.as_ptr()
                },
                buffer_barriers.len() as u32,
                if buffer_barriers.is_empty() {
                    std::ptr::null()
                } else {
                    buffer_barriers.as_ptr()
                },
                image_barriers.len() as u32,
                if image_barriers.is_empty() {
                    std::ptr::null()
                } else {
                    image_barriers.as_ptr()
                },
            );
        }
        Ok(())
    }

    fn create_surface(&self, handle: SurfaceHandle, desc: &SurfaceDesc) -> Result<(), RhiError> {
        #[cfg(windows)]
        {
            let create_surface =
                self.inner
                    .create_win32_surface
                    .ok_or(RhiError::UnsupportedFeature {
                        feature: "Vulkan surface creation",
                    })?;
            let hwnd = desc.native_handle as *mut c_void;
            if hwnd.is_null() {
                return Err(RhiError::InvalidArgument(
                    "surface native handle must not be null".to_string(),
                ));
            }
            // SAFETY: null argument requests the module handle of the
            // executable.
            let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
            if hinstance.is_null() {
                return Err(RhiError::BackendInitFailed(
                    "GetModuleHandleW failed".to_string(),
                ));
            }
            let create_info = VkWin32SurfaceCreateInfoKHR {
                s_type: VK_STRUCTURE_TYPE_WIN32_SURFACE_CREATE_INFO_KHR,
                p_next: std::ptr::null(),
                flags: 0,
                hinstance,
                hwnd,
            };
            let mut raw_surface: crate::ffi::VkSurfaceKHR = Default::default();
            // SAFETY: instance is live and create info references live locals.
            let result = unsafe {
                create_surface(
                    self.inner.raw,
                    &create_info,
                    std::ptr::null(),
                    &mut raw_surface,
                )
            };
            if result != VK_SUCCESS {
                return Err(RhiError::BackendInitFailed(format!(
                    "vkCreateWin32SurfaceKHR failed with VkResult {result}"
                )));
            }
            self.surfaces
                .lock()
                .insert(handle, NativeSurface { raw: raw_surface });
            Ok(())
        }
        #[cfg(target_os = "android")]
        {
            let create_surface =
                self.inner
                    .create_android_surface
                    .ok_or(RhiError::UnsupportedFeature {
                        feature: "Vulkan surface creation",
                    })?;
            let window = desc.native_handle as *mut c_void;
            if window.is_null() {
                return Err(RhiError::InvalidArgument(
                    "surface native handle must not be null".to_string(),
                ));
            }
            let create_info = VkAndroidSurfaceCreateInfoKHR {
                s_type: VK_STRUCTURE_TYPE_ANDROID_SURFACE_CREATE_INFO_KHR,
                p_next: std::ptr::null(),
                flags: 0,
                window,
            };
            let mut raw_surface: crate::ffi::VkSurfaceKHR = Default::default();
            // SAFETY: instance is live and create info references live locals.
            let result = unsafe {
                create_surface(
                    self.inner.raw,
                    &create_info,
                    std::ptr::null(),
                    &mut raw_surface,
                )
            };
            if result != VK_SUCCESS {
                return Err(RhiError::BackendInitFailed(format!(
                    "vkCreateAndroidSurfaceKHR failed with VkResult {result}"
                )));
            }
            self.surfaces
                .lock()
                .insert(handle, NativeSurface { raw: raw_surface });
            Ok(())
        }
        #[cfg(not(any(windows, target_os = "android")))]
        {
            let _ = (handle, desc);
            Err(RhiError::UnsupportedFeature {
                feature: "Vulkan surface creation on this platform",
            })
        }
    }

    fn destroy_surface(&self, handle: SurfaceHandle) -> Result<(), RhiError> {
        if self
            .swapchains
            .lock()
            .values()
            .any(|swapchain| swapchain.surface == handle)
        {
            return Err(RhiError::ResourceInUse(
                "surface still has active swapchains",
            ));
        }
        let surface = self
            .surfaces
            .lock()
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("surface"))?;
        if let Some(destroy_surface) = self.inner.destroy_surface {
            // SAFETY: surface belongs to this instance and is no longer used.
            unsafe {
                destroy_surface(self.inner.raw, surface.raw, std::ptr::null());
            }
        }
        Ok(())
    }

    fn surface_caps(
        &self,
        handle: SurfaceHandle,
        desc: &SurfaceDesc,
    ) -> Result<Option<SurfaceCaps>, RhiError> {
        if !self.inner.surface_extensions_enabled {
            return Err(RhiError::UnsupportedFeature {
                feature: "Vulkan surface queries",
            });
        }
        let raw_surface = self.surface_raw_handle(handle)?;
        let raw_caps = self.query_surface_capabilities(raw_surface)?;
        let raw_formats = self.query_surface_formats(raw_surface)?;
        let raw_present_modes = self.query_surface_present_modes(raw_surface)?;

        let mut formats = Vec::new();
        let mut color_spaces = Vec::new();
        for raw_format in &raw_formats {
            if let Some(format) = texture_format_from_vk(raw_format.format)
                && !formats.contains(&format)
            {
                formats.push(format);
            }
            if let Some(color_space) = color_space_from_vk(raw_format.color_space)
                && !color_spaces.contains(&color_space)
            {
                color_spaces.push(color_space);
            }
        }
        let mut present_modes = Vec::new();
        for &modes in &raw_present_modes {
            if let Some(mode) = present_mode_from_vk(modes)
                && !present_modes.contains(&mode)
            {
                present_modes.push(mode);
            }
        }
        if formats.is_empty() || color_spaces.is_empty() || present_modes.is_empty() {
            return Err(RhiError::BackendInitFailed(
                "Vulkan surface reports no supported formats or present modes".to_string(),
            ));
        }

        let extent = raw_caps.current_extent;
        let (mut width, mut height) = if extent.width != u32::MAX && extent.height != u32::MAX {
            (extent.width, extent.height)
        } else {
            (desc.width, desc.height)
        };
        if width == 0 || height == 0 {
            width = desc.width;
            height = desc.height;
        }
        if raw_caps.min_image_extent.width > 0
            && raw_caps.max_image_extent.width >= raw_caps.min_image_extent.width
        {
            width = width.clamp(
                raw_caps.min_image_extent.width,
                raw_caps.max_image_extent.width,
            );
        }
        if raw_caps.min_image_extent.height > 0
            && raw_caps.max_image_extent.height >= raw_caps.min_image_extent.height
        {
            height = height.clamp(
                raw_caps.min_image_extent.height,
                raw_caps.max_image_extent.height,
            );
        }
        let min_image_count = raw_caps.min_image_count.max(1);
        let max_image_count = if raw_caps.max_image_count == 0 {
            8
        } else {
            raw_caps.max_image_count.max(min_image_count)
        };
        let supports_hdr = formats.contains(&TextureFormat::Rgba16Float)
            && color_spaces.iter().any(|space| space.is_hdr());
        let supports_tearing = present_modes.contains(&PresentMode::Immediate);
        let alpha_modes = supported_alpha_modes(raw_caps.supported_composite_alpha);
        if alpha_modes.is_empty() {
            return Err(RhiError::BackendInitFailed(
                "Vulkan surface reports no supported composite alpha modes".to_string(),
            ));
        }
        let supported_usage =
            texture_usage_from_vk(raw_caps.supported_usage_flags) | TextureUsage::PRESENT;
        Ok(Some(SurfaceCaps {
            width,
            height,
            formats,
            color_spaces,
            present_modes,
            alpha_modes,
            supported_usage,
            min_image_count,
            max_image_count,
            supports_hdr,
            supports_tearing,
        }))
    }

    fn create_swapchain(
        &self,
        handle: SwapchainHandle,
        desc: &SwapchainDesc,
        info: &SwapchainInfo,
        images: &[TextureHandle],
    ) -> Result<(), RhiError> {
        if self.swapchains.lock().contains_key(&handle) {
            return Err(RhiError::InvalidArgument(format!(
                "swapchain handle {handle:?} already exists in backend"
            )));
        }
        let raw_surface = self.surface_raw_handle(desc.surface)?;
        self.ensure_surface_presentable(raw_surface)?;
        let raw_caps = self.query_surface_capabilities(raw_surface)?;
        self.validate_surface_format_pair(raw_surface, info.format, info.color_space)?;
        validate_swapchain_usage(&raw_caps, info.usage)?;
        let composite_alpha =
            choose_composite_alpha(info.alpha_mode, raw_caps.supported_composite_alpha);
        let (raw_swapchain, render_finished_semaphores) =
            self.create_swapchain_objects(info, images, raw_surface, composite_alpha, None)?;
        let native = new_native_swapchain(
            raw_swapchain,
            desc.surface,
            images.to_vec(),
            render_finished_semaphores,
        );
        self.swapchains.lock().insert(handle, native);
        Ok(())
    }

    fn destroy_swapchain(&self, handle: SwapchainHandle) -> Result<(), RhiError> {
        let mut native = self.swapchain_native(handle)?;
        self.wait_device_idle()?;
        if let Some(destroy_swapchain) = self.destroy_swapchain_fn {
            // SAFETY: swapchain belongs to this device and is idle.
            unsafe {
                destroy_swapchain(self.raw_device, native.raw, std::ptr::null());
            }
        }
        let semaphores = take_swapchain_semaphores(&mut native);
        self.destroy_binary_semaphores(semaphores);
        {
            let mut images = self.images.lock();
            for &image in &native.images {
                images.remove(&image);
            }
        }
        self.swapchains.lock().remove(&handle);
        Ok(())
    }

    fn recreate_swapchain(
        &self,
        handle: SwapchainHandle,
        desc: &SwapchainDesc,
        info: &SwapchainInfo,
        images: &[TextureHandle],
    ) -> Result<(), RhiError> {
        let old = self.swapchain_native(handle)?;
        if old.surface != desc.surface {
            return Err(RhiError::InvalidArgument(
                "recreate_swapchain must keep the same surface".to_string(),
            ));
        }
        let raw_surface = self.surface_raw_handle(desc.surface)?;
        self.ensure_surface_presentable(raw_surface)?;
        let raw_caps = self.query_surface_capabilities(raw_surface)?;
        self.validate_surface_format_pair(raw_surface, info.format, info.color_space)?;
        validate_swapchain_usage(&raw_caps, info.usage)?;
        let composite_alpha =
            choose_composite_alpha(info.alpha_mode, raw_caps.supported_composite_alpha);
        self.wait_device_idle()?;
        let mut old = old;
        let (raw_swapchain, render_finished_semaphores) = self.create_swapchain_objects(
            info,
            images,
            raw_surface,
            composite_alpha,
            Some(old.raw),
        )?;
        {
            let mut image_map = self.images.lock();
            for &image in &old.images {
                image_map.remove(&image);
            }
        }
        if let Some(destroy_swapchain) = self.destroy_swapchain_fn {
            // SAFETY: the old swapchain is retired after successful creation
            // of its replacement and the device is idle.
            unsafe {
                destroy_swapchain(self.raw_device, old.raw, std::ptr::null());
            }
        }
        let old_semaphores = take_swapchain_semaphores(&mut old);
        self.destroy_binary_semaphores(old_semaphores);
        let native = new_native_swapchain(
            raw_swapchain,
            desc.surface,
            images.to_vec(),
            render_finished_semaphores,
        );
        self.swapchains.lock().insert(handle, native);
        Ok(())
    }

    fn acquire_next_image(
        &self,
        swapchain: SwapchainHandle,
    ) -> Result<Option<AcquireResult>, RhiError> {
        let acquire = self
            .acquire_next_image_fn
            .ok_or(RhiError::UnsupportedFeature {
                feature: "Vulkan swapchain acquire",
            })?;
        let (raw_swapchain, acquire_semaphore) = {
            let mut swapchains = self.swapchains.lock();
            let native = swapchains
                .get_mut(&swapchain)
                .ok_or(RhiError::InvalidHandle("swapchain"))?;
            if native.acquired_image.is_some() {
                return Err(RhiError::InvalidArgument(
                    "swapchain image is already acquired in backend".to_string(),
                ));
            }
            if native.render_finished_pending.is_some() {
                return Err(RhiError::InvalidArgument(
                    "previous swapchain presentation is still pending in backend".to_string(),
                ));
            }
            if let Some(stale) = native.acquire_semaphore_pending.take() {
                native.retired_semaphores.push(stale);
            }
            let semaphore = match native.free_acquire_semaphores.pop() {
                Some(semaphore) => semaphore,
                None => self.create_binary_semaphore()?,
            };
            (native.raw, semaphore)
        };
        let mut image_index = 0u32;
        // SAFETY: swapchain and semaphore are live and owned by this device.
        let result = unsafe {
            acquire(
                self.raw_device,
                raw_swapchain,
                u64::MAX,
                acquire_semaphore,
                VkFence::default(),
                &mut image_index,
            )
        };
        match result {
            VK_ERROR_OUT_OF_DATE_KHR => {
                let mut swapchains = self.swapchains.lock();
                if let Some(native) = swapchains.get_mut(&swapchain) {
                    native.free_acquire_semaphores.push(acquire_semaphore);
                }
                Ok(Some(AcquireResult::OutOfDate))
            }
            VK_SUCCESS | VK_SUBOPTIMAL_KHR => {
                let mut swapchains = self.swapchains.lock();
                let native = swapchains
                    .get_mut(&swapchain)
                    .ok_or(RhiError::InvalidHandle("swapchain"))?;
                if image_index as usize >= native.images.len() {
                    native.retired_semaphores.push(acquire_semaphore);
                    return Err(RhiError::BackendInitFailed(format!(
                        "vkAcquireNextImageKHR returned out-of-range image index {image_index}"
                    )));
                }
                let previous = {
                    let slot = &mut native.image_acquire_semaphores[image_index as usize];
                    slot.replace(acquire_semaphore)
                };
                if let Some(previous) = previous {
                    native.free_acquire_semaphores.push(previous);
                }
                native.acquired_image = Some(image_index);
                native.acquire_semaphore_pending = Some(acquire_semaphore);
                native.acquired_used_by_submit = false;
                native.render_finished_pending = None;
                let texture = native.images[image_index as usize];
                Ok(Some(AcquireResult::Acquired {
                    image_index,
                    texture,
                    suboptimal: result == VK_SUBOPTIMAL_KHR,
                }))
            }
            other => {
                let mut swapchains = self.swapchains.lock();
                if let Some(native) = swapchains.get_mut(&swapchain) {
                    native.free_acquire_semaphores.push(acquire_semaphore);
                }
                Err(RhiError::BackendInitFailed(format!(
                    "vkAcquireNextImageKHR failed with VkResult {other}"
                )))
            }
        }
    }

    fn abandon_swapchain_image(&self, swapchain: SwapchainHandle) -> Result<(), RhiError> {
        let mut swapchains = self.swapchains.lock();
        let native = swapchains
            .get_mut(&swapchain)
            .ok_or(RhiError::InvalidHandle("swapchain"))?;
        let acquired = native.acquired_image.take();
        if let Some(semaphore) = native.acquire_semaphore_pending.take() {
            if let Some(image_index) = acquired
                && native.image_acquire_semaphores[image_index as usize] == Some(semaphore)
            {
                native.image_acquire_semaphores[image_index as usize] = None;
            }
            native.retired_semaphores.push(semaphore);
        }
        if let Some(image_index) = native.render_finished_pending.take() {
            let new_semaphore = self.create_binary_semaphore()?;
            let old = std::mem::replace(
                &mut native.render_finished_semaphores[image_index as usize],
                new_semaphore,
            );
            native.retired_semaphores.push(old);
        }
        native.acquired_used_by_submit = false;
        Ok(())
    }

    fn present(
        &self,
        queue: QueueHandle,
        swapchain: SwapchainHandle,
        image_index: u32,
    ) -> Result<Option<PresentResult>, RhiError> {
        self.present_with_info(queue, swapchain, image_index, None, None)
    }

    fn present_with_info(
        &self,
        queue: QueueHandle,
        swapchain: SwapchainHandle,
        image_index: u32,
        present_id: Option<u64>,
        fence: Option<FenceHandle>,
    ) -> Result<Option<PresentResult>, RhiError> {
        if present_id.is_some() && !self.present_id_enabled {
            return Err(RhiError::UnsupportedFeature {
                feature: "Vulkan swapchain present id",
            });
        }
        if fence.is_some() && !self.swapchain_maintenance_enabled {
            return Err(RhiError::UnsupportedFeature {
                feature: "Vulkan swapchain present fence",
            });
        }
        let raw_present_fence = if let Some(fence_handle) = fence {
            match self.fence_native(fence_handle)? {
                NativeFence::Binary(raw) => Some(raw),
                NativeFence::Timeline(_) => {
                    return Err(RhiError::InvalidArgument(
                        "Vulkan present fence must be a binary fence".to_string(),
                    ));
                }
            }
        } else {
            None
        };
        let raw_queue = self
            .queues
            .lock()
            .get(&queue)
            .map(|queue| queue.raw)
            .ok_or(RhiError::InvalidHandle("queue"))?;
        let queue_present = self.queue_present_fn.ok_or(RhiError::UnsupportedFeature {
            feature: "Vulkan swapchain present",
        })?;
        let (raw_swapchain, wait_semaphore, use_wait_idle, direct_acquire_wait) = {
            let mut swapchains = self.swapchains.lock();
            let native = swapchains
                .get_mut(&swapchain)
                .ok_or(RhiError::InvalidHandle("swapchain"))?;
            if image_index as usize >= native.images.len() {
                return Err(RhiError::InvalidArgument(format!(
                    "swapchain image index {image_index} is out of range"
                )));
            }
            let signal_pending = native.render_finished_pending == Some(image_index);
            let mut direct_acquire_wait = false;
            let wait_semaphore = if signal_pending {
                Some(native.render_finished_semaphores[image_index as usize])
            } else if native.acquired_used_by_submit {
                None
            } else if let Some(semaphore) = native.acquire_semaphore_pending.take() {
                direct_acquire_wait = true;
                Some(semaphore)
            } else {
                None
            };
            let use_wait_idle = !signal_pending && native.acquired_used_by_submit;
            (
                native.raw,
                wait_semaphore,
                use_wait_idle,
                direct_acquire_wait,
            )
        };
        if use_wait_idle {
            let queue_wait_idle = self
                .queue_wait_idle_fn
                .ok_or(RhiError::UnsupportedFeature {
                    feature: "Vulkan queue wait idle",
                })?;
            // SAFETY: queue belongs to this device.
            let idle = unsafe { queue_wait_idle(raw_queue) };
            if idle != VK_SUCCESS {
                return Err(RhiError::BackendInitFailed(format!(
                    "vkQueueWaitIdle failed with VkResult {idle}"
                )));
            }
        }
        let swapchains = [raw_swapchain];
        let image_indices = [image_index];
        let wait_semaphores = wait_semaphore.map(|semaphore| [semaphore]);
        let present_id_value = present_id.unwrap_or(0);
        let present_ids = [present_id_value];
        let fence_values = [raw_present_fence.unwrap_or_default()];
        let mut present_id_info = VkPresentIdKHR {
            s_type: VK_STRUCTURE_TYPE_PRESENT_ID_KHR,
            p_next: std::ptr::null(),
            swapchain_count: 1,
            p_present_ids: present_ids.as_ptr(),
        };
        let mut present_fence_info = VkSwapchainPresentFenceInfoKHR {
            s_type: VK_STRUCTURE_TYPE_SWAPCHAIN_PRESENT_FENCE_INFO_KHR,
            p_next: std::ptr::null(),
            swapchain_count: 1,
            p_fences: fence_values.as_ptr(),
        };
        let mut present_p_next: *const c_void = std::ptr::null();
        if raw_present_fence.is_some() {
            present_fence_info.p_next = present_p_next;
            present_p_next = (&present_fence_info as *const VkSwapchainPresentFenceInfoKHR).cast();
        }
        if present_id.is_some() {
            present_id_info.p_next = present_p_next;
            present_p_next = (&present_id_info as *const VkPresentIdKHR).cast();
        }
        let present_info = VkPresentInfoKHR {
            s_type: VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
            p_next: present_p_next,
            wait_semaphore_count: wait_semaphores.as_ref().map_or(0, |_| 1),
            p_wait_semaphores: wait_semaphores
                .as_ref()
                .map_or(std::ptr::null(), |semaphores| semaphores.as_ptr()),
            swapchain_count: 1,
            p_swapchains: swapchains.as_ptr(),
            p_image_indices: image_indices.as_ptr(),
            p_results: std::ptr::null_mut(),
        };
        // SAFETY: queue, swapchain, image index, chain structures, and wait
        // semaphore are valid and live for the duration of the call.
        let result = unsafe { queue_present(raw_queue, &present_info) };
        match result {
            VK_SUCCESS | VK_SUBOPTIMAL_KHR | VK_ERROR_OUT_OF_DATE_KHR => {
                let mut swapchains = self.swapchains.lock();
                if let Some(native) = swapchains.get_mut(&swapchain) {
                    native.acquired_image = None;
                    native.render_finished_pending = None;
                    native.acquired_used_by_submit = false;
                }
                match result {
                    VK_SUCCESS => Ok(Some(PresentResult::Presented)),
                    VK_SUBOPTIMAL_KHR => Ok(Some(PresentResult::Suboptimal)),
                    VK_ERROR_OUT_OF_DATE_KHR => Ok(Some(PresentResult::OutOfDate)),
                    _ => unreachable!(),
                }
            }
            other => {
                if direct_acquire_wait && let Some(semaphore) = wait_semaphore {
                    let mut swapchains = self.swapchains.lock();
                    if let Some(native) = swapchains.get_mut(&swapchain) {
                        if native.image_acquire_semaphores[image_index as usize] == Some(semaphore)
                        {
                            native.image_acquire_semaphores[image_index as usize] = None;
                        }
                        native.retired_semaphores.push(semaphore);
                    }
                }
                Err(RhiError::BackendInitFailed(format!(
                    "vkQueuePresentKHR failed with VkResult {other}"
                )))
            }
        }
    }

    fn wait_for_present(
        &self,
        swapchain: SwapchainHandle,
        present_id: u64,
        timeout_ns: u64,
    ) -> Result<Option<PresentWaitResult>, RhiError> {
        let wait_for_present = self
            .wait_for_present_fn
            .ok_or(RhiError::UnsupportedFeature {
                feature: "Vulkan present wait",
            })?;
        if !self.present_wait_enabled {
            return Err(RhiError::UnsupportedFeature {
                feature: "Vulkan present wait",
            });
        }
        let raw_swapchain = self
            .swapchains
            .lock()
            .get(&swapchain)
            .map(|swapchain| swapchain.raw)
            .ok_or(RhiError::InvalidHandle("swapchain"))?;
        // SAFETY: device and swapchain are live and present_id was submitted
        // through this device's present path.
        let result =
            unsafe { wait_for_present(self.raw_device, raw_swapchain, present_id, timeout_ns) };
        match result {
            VK_SUCCESS => Ok(Some(PresentWaitResult::Signaled)),
            VK_TIMEOUT => Ok(Some(PresentWaitResult::Timeout)),
            other => Err(RhiError::BackendInitFailed(format!(
                "vkWaitForPresentKHR failed with VkResult {other}"
            ))),
        }
    }

    fn create_shader_module(
        &self,
        handle: ShaderModuleHandle,
        desc: &ShaderModuleDesc,
    ) -> Result<(), RhiError> {
        if !desc.code.len().is_multiple_of(4) {
            return Err(RhiError::InvalidArgument(
                "Vulkan shader module code size must be a multiple of 4 bytes".to_string(),
            ));
        }
        let words: Vec<u32> = desc
            .code
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| u32::from_le_bytes(*chunk))
            .collect();
        let create_info = VkShaderModuleCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            code_size: desc.code.len(),
            p_code: words.as_ptr(),
        };
        let mut raw: VkShaderModule = Default::default();
        // SAFETY: device is valid, create info references live locals, and
        // SPIR-V words stay alive for the duration of the call.
        let result = unsafe {
            (self.create_shader_module_fn)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateShaderModule failed with VkResult {result}"
            )));
        }
        let entry_point = CString::new(desc.entry_point.as_str()).map_err(|_| {
            RhiError::InvalidArgument(
                "shader entry point must not contain interior NUL".to_string(),
            )
        })?;
        let stage = match desc.stage {
            ShaderStage::Vertex => VK_SHADER_STAGE_VERTEX_BIT as i32,
            ShaderStage::Fragment => VK_SHADER_STAGE_FRAGMENT_BIT as i32,
            ShaderStage::Compute => VK_SHADER_STAGE_COMPUTE_BIT as i32,
        };
        self.shader_modules.lock().insert(
            handle,
            NativeShaderModule {
                raw,
                stage,
                entry_point,
            },
        );
        Ok(())
    }

    fn destroy_shader_module(&self, handle: ShaderModuleHandle) -> Result<(), RhiError> {
        let module = self
            .shader_modules
            .lock()
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("shader module"))?;
        // SAFETY: shader module was created by this device and is no longer
        // referenced by active pipelines.
        unsafe {
            (self.destroy_shader_module_fn)(self.raw_device, module.raw, std::ptr::null());
        }
        Ok(())
    }

    fn create_binding_layout(
        &self,
        handle: BindingLayoutHandle,
        desc: &BindingLayoutDesc,
    ) -> Result<(), RhiError> {
        if desc.bindings.iter().any(|binding| binding.partially_bound) && !self.bindless_enabled {
            return Err(RhiError::UnsupportedFeature {
                feature: "partially bound descriptor arrays",
            });
        }
        let mut set_layouts = [VkDescriptorSetLayout::default(); 4];
        for group in 0..4usize {
            let group_bindings: Vec<&BindingDesc> = desc
                .bindings
                .iter()
                .filter(|binding| binding.group as usize == group)
                .collect();
            let bindings: Vec<VkDescriptorSetLayoutBinding> = group_bindings
                .iter()
                .map(|binding| VkDescriptorSetLayoutBinding {
                    binding: binding.binding,
                    descriptor_type: vk_descriptor_type(binding.kind, binding.dynamic_offset),
                    descriptor_count: binding.count,
                    stage_flags: vk_shader_stage_flags(binding.stages),
                    p_immutable_samplers: std::ptr::null(),
                })
                .collect();
            let binding_flags: Vec<u32> = group_bindings
                .iter()
                .map(|binding| {
                    if binding.partially_bound {
                        VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT
                    } else {
                        0
                    }
                })
                .collect();
            let has_binding_flags = binding_flags.iter().any(|&flags| flags != 0);
            let binding_flags_info = VkDescriptorSetLayoutBindingFlagsCreateInfo {
                s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO,
                p_next: std::ptr::null(),
                binding_count: binding_flags.len() as u32,
                p_binding_flags: if has_binding_flags {
                    binding_flags.as_ptr()
                } else {
                    std::ptr::null()
                },
            };
            let create_info = VkDescriptorSetLayoutCreateInfo {
                s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
                p_next: if has_binding_flags {
                    (&binding_flags_info as *const VkDescriptorSetLayoutBindingFlagsCreateInfo)
                        .cast()
                } else {
                    std::ptr::null()
                },
                flags: 0,
                binding_count: bindings.len() as u32,
                p_bindings: if bindings.is_empty() {
                    std::ptr::null()
                } else {
                    bindings.as_ptr()
                },
            };
            let mut raw: VkDescriptorSetLayout = Default::default();
            // SAFETY: device is valid and create info references live locals.
            let result = unsafe {
                (self.create_descriptor_set_layout_fn)(
                    self.raw_device,
                    &create_info,
                    std::ptr::null(),
                    &mut raw,
                )
            };
            if result != VK_SUCCESS {
                for layout in &set_layouts[..group] {
                    // SAFETY: layout was created above and is rolled back.
                    unsafe {
                        (self.destroy_descriptor_set_layout_fn)(
                            self.raw_device,
                            *layout,
                            std::ptr::null(),
                        );
                    }
                }
                return Err(RhiError::BackendInitFailed(format!(
                    "vkCreateDescriptorSetLayout failed with VkResult {result}"
                )));
            }
            set_layouts[group] = raw;
        }
        self.binding_layouts.lock().insert(
            handle,
            NativeBindingLayout {
                set_layouts,
                bindings: desc.bindings.clone(),
            },
        );
        Ok(())
    }

    fn destroy_binding_layout(&self, handle: BindingLayoutHandle) -> Result<(), RhiError> {
        let layout = self
            .binding_layouts
            .lock()
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("binding layout"))?;
        for set_layout in layout.set_layouts {
            // SAFETY: descriptor set layout was created by this device and is
            // no longer referenced by pipeline layouts or binding sets.
            unsafe {
                (self.destroy_descriptor_set_layout_fn)(
                    self.raw_device,
                    set_layout,
                    std::ptr::null(),
                );
            }
        }
        Ok(())
    }

    fn create_pipeline_layout(
        &self,
        handle: PipelineLayoutHandle,
        desc: &PipelineLayoutDesc,
    ) -> Result<(), RhiError> {
        let set_layouts = self
            .binding_layouts
            .lock()
            .get(&desc.binding_layout)
            .map(|layout| layout.set_layouts)
            .ok_or(RhiError::InvalidHandle("binding layout"))?;
        let push_ranges: Vec<VkPushConstantRange> = desc
            .push_constant_ranges
            .iter()
            .map(|range| VkPushConstantRange {
                stage_flags: vk_shader_stage_flags(range.stages),
                offset: range.offset,
                size: range.size,
            })
            .collect();
        let create_info = VkPipelineLayoutCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            set_layout_count: 4,
            p_set_layouts: set_layouts.as_ptr(),
            push_constant_range_count: push_ranges.len() as u32,
            p_push_constant_ranges: if push_ranges.is_empty() {
                std::ptr::null()
            } else {
                push_ranges.as_ptr()
            },
        };
        let mut raw: VkPipelineLayout = Default::default();
        // SAFETY: device is valid and all referenced arrays are live.
        let result = unsafe {
            (self.create_pipeline_layout_fn)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreatePipelineLayout failed with VkResult {result}"
            )));
        }
        self.pipeline_layouts.lock().insert(
            handle,
            NativePipelineLayout {
                raw,
                binding_layout: desc.binding_layout,
            },
        );
        Ok(())
    }

    fn destroy_pipeline_layout(&self, handle: PipelineLayoutHandle) -> Result<(), RhiError> {
        let layout = self
            .pipeline_layouts
            .lock()
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("pipeline layout"))?;
        // SAFETY: pipeline layout was created by this device and is no longer
        // referenced by active pipelines.
        unsafe {
            (self.destroy_pipeline_layout_fn)(self.raw_device, layout.raw, std::ptr::null());
        }
        Ok(())
    }

    fn create_binding_set(
        &self,
        handle: BindingSetHandle,
        layout: BindingLayoutHandle,
    ) -> Result<(), RhiError> {
        let (set_layouts, bindings) = {
            let layouts = self.binding_layouts.lock();
            let layout = layouts
                .get(&layout)
                .ok_or(RhiError::InvalidHandle("binding layout"))?;
            (layout.set_layouts, layout.bindings.clone())
        };
        let mut counts: BTreeMap<i32, u32> = BTreeMap::new();
        for binding in &bindings {
            let descriptor_type = vk_descriptor_type(binding.kind, binding.dynamic_offset);
            let entry = counts.entry(descriptor_type).or_insert(0);
            *entry = entry.saturating_add(binding.count);
        }
        let pool_sizes: Vec<VkDescriptorPoolSize> = counts
            .into_iter()
            .map(|(descriptor_type, descriptor_count)| VkDescriptorPoolSize {
                descriptor_type,
                descriptor_count,
            })
            .collect();
        let pool_info = VkDescriptorPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            max_sets: 4,
            pool_size_count: pool_sizes.len() as u32,
            p_pool_sizes: if pool_sizes.is_empty() {
                std::ptr::null()
            } else {
                pool_sizes.as_ptr()
            },
        };
        let mut raw_pool: VkDescriptorPool = Default::default();
        // SAFETY: device is valid and pool sizes reference live locals.
        let result = unsafe {
            (self.create_descriptor_pool_fn)(
                self.raw_device,
                &pool_info,
                std::ptr::null(),
                &mut raw_pool,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateDescriptorPool failed with VkResult {result}"
            )));
        }
        let mut sets = [VkDescriptorSet::default(); 4];
        let allocate_info = VkDescriptorSetAllocateInfo {
            s_type: VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
            p_next: std::ptr::null(),
            descriptor_pool: raw_pool,
            descriptor_set_count: 4,
            p_set_layouts: set_layouts.as_ptr(),
        };
        // SAFETY: pool and set layouts are live and output array has room for
        // four descriptor sets.
        let result = unsafe {
            (self.allocate_descriptor_sets_fn)(self.raw_device, &allocate_info, sets.as_mut_ptr())
        };
        if result != VK_SUCCESS {
            // SAFETY: pool was created above and is not published.
            unsafe {
                (self.destroy_descriptor_pool_fn)(self.raw_device, raw_pool, std::ptr::null());
            }
            return Err(RhiError::BackendInitFailed(format!(
                "vkAllocateDescriptorSets failed with VkResult {result}"
            )));
        }
        self.binding_sets.lock().insert(
            handle,
            NativeBindingSet {
                pool: raw_pool,
                sets,
                layout,
                writes: Vec::new(),
            },
        );
        Ok(())
    }

    fn destroy_binding_set(&self, handle: BindingSetHandle) -> Result<(), RhiError> {
        let binding_set = self
            .binding_sets
            .lock()
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("binding set"))?;
        // SAFETY: pool owns all descriptor sets in the binding set and is no
        // longer referenced by active command buffers.
        unsafe {
            (self.destroy_descriptor_pool_fn)(self.raw_device, binding_set.pool, std::ptr::null());
        }
        Ok(())
    }

    fn update_binding_set(
        &self,
        handle: BindingSetHandle,
        writes: &[BindingSetWrite],
    ) -> Result<(), RhiError> {
        if writes.is_empty() {
            return Ok(());
        }
        let (sets, layout) = {
            let binding_set = self
                .binding_sets
                .lock()
                .get(&handle)
                .cloned()
                .ok_or(RhiError::InvalidHandle("binding set"))?;
            (binding_set.sets, binding_set.layout)
        };
        self.write_binding_set_descriptors(&sets, layout, writes)?;
        if let Some(binding_set) = self.binding_sets.lock().get_mut(&handle) {
            for write in writes {
                if let Some(existing) = binding_set.writes.iter_mut().find(|existing| {
                    existing.group == write.group
                        && existing.binding == write.binding
                        && existing.array_index == write.array_index
                }) {
                    *existing = *write;
                } else {
                    binding_set.writes.push(*write);
                }
            }
        }
        Ok(())
    }

    fn create_pipeline_cache(
        &self,
        handle: PipelineCacheHandle,
        desc: &PipelineCacheDesc,
    ) -> Result<(), RhiError> {
        let p_initial_data = if desc.initial_data.is_empty() {
            std::ptr::null()
        } else {
            desc.initial_data.as_ptr().cast()
        };
        let create_info = VkPipelineCacheCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            initial_data_size: desc.initial_data.len(),
            p_initial_data,
        };
        let mut raw: VkPipelineCache = Default::default();
        // SAFETY: device is live, create info and initial data are live for
        // the duration of the call, and the output pointer is valid.
        let result = unsafe {
            (self.create_pipeline_cache_fn)(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreatePipelineCache failed with VkResult {result}"
            )));
        }
        self.pipeline_caches
            .lock()
            .insert(handle, NativePipelineCache { raw });
        Ok(())
    }

    fn destroy_pipeline_cache(&self, handle: PipelineCacheHandle) -> Result<(), RhiError> {
        let cache = self
            .pipeline_caches
            .lock()
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("pipeline cache"))?;
        // SAFETY: pipeline cache belongs to this device and no core pipeline
        // references it.
        unsafe {
            (self.destroy_pipeline_cache_fn)(self.raw_device, cache.raw, std::ptr::null());
        }
        Ok(())
    }

    fn merge_pipeline_caches(
        &self,
        target: PipelineCacheHandle,
        sources: &[PipelineCacheHandle],
    ) -> Result<(), RhiError> {
        if sources.is_empty() {
            return Ok(());
        }
        let raw_target = self.pipeline_cache_raw(target)?;
        let raw_sources = {
            let caches = self.pipeline_caches.lock();
            sources
                .iter()
                .map(|handle| {
                    caches
                        .get(handle)
                        .map(|cache| cache.raw)
                        .ok_or(RhiError::InvalidHandle("pipeline cache"))
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        let count = u32::try_from(raw_sources.len()).map_err(|_| {
            RhiError::InvalidArgument("too many source pipeline caches to merge".to_string())
        })?;
        // SAFETY: target and source caches belong to this device and remain
        // alive under the core validation lock until this call returns.
        let result = unsafe {
            (self.merge_pipeline_caches_fn)(
                self.raw_device,
                raw_target,
                count,
                raw_sources.as_ptr(),
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkMergePipelineCaches failed with VkResult {result}"
            )));
        }
        Ok(())
    }

    fn pipeline_cache_data(
        &self,
        handle: PipelineCacheHandle,
    ) -> Result<Option<Vec<u8>>, RhiError> {
        let raw = self.pipeline_cache_raw(handle)?;
        let mut size = 0usize;
        // SAFETY: cache belongs to this device and a null data pointer asks
        // for the required size.
        let result = unsafe {
            (self.get_pipeline_cache_data_fn)(self.raw_device, raw, &mut size, std::ptr::null_mut())
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkGetPipelineCacheData (size query) failed with VkResult {result}"
            )));
        }
        if size == 0 {
            return Ok(Some(Vec::new()));
        }
        let mut data = vec![0u8; size];
        loop {
            let mut requested = data.len();
            // SAFETY: data buffer has `requested` writable bytes and cache is
            // live.
            let result = unsafe {
                (self.get_pipeline_cache_data_fn)(
                    self.raw_device,
                    raw,
                    &mut requested,
                    data.as_mut_ptr().cast(),
                )
            };
            match result {
                VK_SUCCESS => {
                    data.truncate(requested.min(data.len()));
                    return Ok(Some(data));
                }
                VK_INCOMPLETE if requested > data.len() => {
                    data.resize(requested, 0);
                }
                VK_INCOMPLETE => {
                    data.truncate(requested);
                    return Ok(Some(data));
                }
                other => {
                    return Err(RhiError::BackendInitFailed(format!(
                        "vkGetPipelineCacheData failed with VkResult {other}"
                    )));
                }
            }
        }
    }

    fn create_graphics_pipeline(
        &self,
        handle: GraphicsPipelineHandle,
        desc: &GraphicsPipelineDesc,
    ) -> Result<(), RhiError> {
        let vertex = self.shader_module_native(desc.vertex_shader)?;
        let fragment = desc
            .fragment_shader
            .map(|handle| self.shader_module_native(handle))
            .transpose()?;
        let layout = self.pipeline_layout_raw(desc.layout)?;
        let render_pass = self
            .render_passes
            .lock()
            .get(&desc.render_pass)
            .map(|pass| pass.raw)
            .ok_or(RhiError::InvalidHandle("render pass"))?;
        let mut stages = Vec::with_capacity(2);
        stages.push(VkPipelineShaderStageCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            stage: vertex.stage,
            module: vertex.raw,
            p_name: vertex.entry_point.as_ptr(),
            p_specialization_info: std::ptr::null(),
        });
        if let Some(fragment) = &fragment {
            stages.push(VkPipelineShaderStageCreateInfo {
                s_type: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
                p_next: std::ptr::null(),
                flags: 0,
                stage: fragment.stage,
                module: fragment.raw,
                p_name: fragment.entry_point.as_ptr(),
                p_specialization_info: std::ptr::null(),
            });
        }
        let mut vertex_bindings = Vec::with_capacity(desc.vertex_buffers.len());
        let mut vertex_attributes = Vec::new();
        for (slot, vertex_layout) in desc.vertex_buffers.iter().enumerate() {
            vertex_bindings.push(VkVertexInputBindingDescription {
                binding: slot as u32,
                stride: vertex_layout.stride,
                input_rate: match vertex_layout.step_mode {
                    VertexStepMode::Vertex => VK_VERTEX_INPUT_RATE_VERTEX,
                    VertexStepMode::Instance => VK_VERTEX_INPUT_RATE_INSTANCE,
                },
            });
            for attribute in &vertex_layout.attributes {
                vertex_attributes.push(VkVertexInputAttributeDescription {
                    location: attribute.location,
                    binding: slot as u32,
                    format: vk_vertex_format(attribute.format),
                    offset: attribute.offset,
                });
            }
        }
        let vertex_input_state = VkPipelineVertexInputStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            vertex_binding_description_count: vertex_bindings.len() as u32,
            p_vertex_binding_descriptions: if vertex_bindings.is_empty() {
                std::ptr::null()
            } else {
                vertex_bindings.as_ptr()
            },
            vertex_attribute_description_count: vertex_attributes.len() as u32,
            p_vertex_attribute_descriptions: if vertex_attributes.is_empty() {
                std::ptr::null()
            } else {
                vertex_attributes.as_ptr()
            },
        };
        let input_assembly_state = VkPipelineInputAssemblyStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            topology: vk_primitive_topology(desc.primitive.topology),
            primitive_restart_enable: 0,
        };
        let static_viewport = desc.viewport.unwrap_or(Viewport {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            min_depth: 0.0,
            max_depth: 1.0,
        });
        let static_scissor = desc.scissor.unwrap_or(Rect2D {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        });
        let vk_viewport = VkViewport {
            x: static_viewport.x,
            y: static_viewport.y,
            width: static_viewport.width,
            height: static_viewport.height,
            min_depth: static_viewport.min_depth,
            max_depth: static_viewport.max_depth,
        };
        let vk_scissor = VkRect2D {
            offset: VkOffset2D {
                x: static_scissor.x,
                y: static_scissor.y,
            },
            extent: VkExtent2D {
                width: static_scissor.width,
                height: static_scissor.height,
            },
        };
        let viewport_state = VkPipelineViewportStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            viewport_count: 1,
            p_viewports: &vk_viewport,
            scissor_count: 1,
            p_scissors: &vk_scissor,
        };
        let rasterization_state = VkPipelineRasterizationStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            depth_clamp_enable: 0,
            rasterizer_discard_enable: 0,
            polygon_mode: vk_polygon_mode(desc.rasterization.polygon_mode),
            cull_mode: vk_cull_mode(desc.rasterization.cull_mode),
            front_face: vk_front_face(desc.rasterization.front_face),
            depth_bias_enable: 0,
            depth_bias_constant_factor: 0.0,
            depth_bias_clamp: 0.0,
            depth_bias_slope_factor: 0.0,
            line_width: 1.0,
        };
        let multisample_state = VkPipelineMultisampleStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            rasterization_samples: vk_sample_count(desc.multisample.sample_count)?,
            sample_shading_enable: 0,
            min_sample_shading: 1.0,
            p_sample_mask: std::ptr::null(),
            alpha_to_coverage_enable: u32::from(desc.multisample.alpha_to_coverage),
            alpha_to_one_enable: 0,
        };
        let depth_stencil_state =
            desc.depth_stencil
                .as_ref()
                .map(|state| VkPipelineDepthStencilStateCreateInfo {
                    s_type: VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
                    p_next: std::ptr::null(),
                    flags: 0,
                    depth_test_enable: u32::from(state.depth_test),
                    depth_write_enable: u32::from(state.depth_write),
                    depth_compare_op: vk_compare_op(state.depth_compare),
                    depth_bounds_test_enable: 0,
                    stencil_test_enable: 0,
                    front: VkStencilOpState::default(),
                    back: VkStencilOpState::default(),
                    min_depth_bounds: 0.0,
                    max_depth_bounds: 1.0,
                });
        let blend_attachments: Vec<VkPipelineColorBlendAttachmentState> = desc
            .color_targets
            .iter()
            .map(|target| {
                let (
                    blend_enable,
                    src_color_blend_factor,
                    dst_color_blend_factor,
                    color_blend_op,
                    src_alpha_blend_factor,
                    dst_alpha_blend_factor,
                    alpha_blend_op,
                ) = match target.blend {
                    Some(blend) => (
                        1,
                        vk_blend_factor(blend.color.src_factor),
                        vk_blend_factor(blend.color.dst_factor),
                        vk_blend_operation(blend.color.operation),
                        vk_blend_factor(blend.alpha.src_factor),
                        vk_blend_factor(blend.alpha.dst_factor),
                        vk_blend_operation(blend.alpha.operation),
                    ),
                    None => (
                        0,
                        VK_BLEND_FACTOR_ONE,
                        VK_BLEND_FACTOR_ZERO,
                        VK_BLEND_OP_ADD,
                        VK_BLEND_FACTOR_ONE,
                        VK_BLEND_FACTOR_ZERO,
                        VK_BLEND_OP_ADD,
                    ),
                };
                VkPipelineColorBlendAttachmentState {
                    blend_enable,
                    src_color_blend_factor,
                    dst_color_blend_factor,
                    color_blend_op,
                    src_alpha_blend_factor,
                    dst_alpha_blend_factor,
                    alpha_blend_op,
                    color_write_mask: target.write_mask.bits(),
                }
            })
            .collect();
        let color_blend_state = VkPipelineColorBlendStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            logic_op_enable: 0,
            logic_op: 0,
            attachment_count: blend_attachments.len() as u32,
            p_attachments: if blend_attachments.is_empty() {
                std::ptr::null()
            } else {
                blend_attachments.as_ptr()
            },
            blend_constants: [0.0; 4],
        };
        if desc.rasterization.polygon_mode != resonate_rhi::PolygonMode::Fill
            && !self.has_core_feature(13)
        {
            return Err(RhiError::UnsupportedFeature {
                feature: "line polygon mode",
            });
        }
        let mut dynamic_states = Vec::with_capacity(desc.dynamic_states.len());
        for state in &desc.dynamic_states {
            if matches!(state, resonate_rhi::DynamicState::DepthBounds)
                && !self.has_core_feature(14)
            {
                return Err(RhiError::UnsupportedFeature {
                    feature: "depth bounds dynamic state",
                });
            }
            let raw = vk_dynamic_state(*state).ok_or(RhiError::UnsupportedFeature {
                feature: "requested Vulkan dynamic pipeline state",
            })?;
            dynamic_states.push(raw);
        }
        let dynamic_state = VkPipelineDynamicStateCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            dynamic_state_count: dynamic_states.len() as u32,
            p_dynamic_states: if dynamic_states.is_empty() {
                std::ptr::null()
            } else {
                dynamic_states.as_ptr()
            },
        };
        let create_info = VkGraphicsPipelineCreateInfo {
            s_type: VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            stage_count: stages.len() as u32,
            p_stages: stages.as_ptr(),
            p_vertex_input_state: &vertex_input_state,
            p_input_assembly_state: &input_assembly_state,
            p_tessellation_state: std::ptr::null(),
            p_viewport_state: &viewport_state,
            p_rasterization_state: &rasterization_state,
            p_multisample_state: &multisample_state,
            p_depth_stencil_state: depth_stencil_state
                .as_ref()
                .map_or(std::ptr::null(), |state| state as *const _),
            p_color_blend_state: &color_blend_state,
            p_dynamic_state: &dynamic_state,
            layout,
            render_pass,
            subpass: desc.subpass,
            base_pipeline_handle: Default::default(),
            base_pipeline_index: -1,
        };
        let pipeline_cache = match desc.pipeline_cache {
            Some(cache) => self.pipeline_cache_raw(cache)?,
            None => VkPipelineCache::default(),
        };
        let mut raw: VkPipeline = Default::default();
        // SAFETY: device is valid, all referenced state structures are live,
        // and the shader modules remain alive through pipeline creation.
        let result = unsafe {
            (self.create_graphics_pipelines_fn)(
                self.raw_device,
                pipeline_cache,
                1,
                &create_info,
                std::ptr::null(),
                &mut raw,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateGraphicsPipelines failed with VkResult {result}"
            )));
        }
        self.graphics_pipelines
            .lock()
            .insert(handle, NativePipeline { raw });
        Ok(())
    }

    fn destroy_graphics_pipeline(&self, handle: GraphicsPipelineHandle) -> Result<(), RhiError> {
        let pipeline = self
            .graphics_pipelines
            .lock()
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("graphics pipeline"))?;
        // SAFETY: pipeline was created by this device and is no longer used by
        // submitted command buffers.
        unsafe {
            (self.destroy_pipeline_fn)(self.raw_device, pipeline.raw, std::ptr::null());
        }
        Ok(())
    }

    fn create_compute_pipeline(
        &self,
        handle: ComputePipelineHandle,
        desc: &ComputePipelineDesc,
    ) -> Result<(), RhiError> {
        let shader = self.shader_module_native(desc.shader)?;
        let layout = self.pipeline_layout_raw(desc.layout)?;
        let stage = VkPipelineShaderStageCreateInfo {
            s_type: VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            stage: VK_SHADER_STAGE_COMPUTE_BIT as i32,
            module: shader.raw,
            p_name: shader.entry_point.as_ptr(),
            p_specialization_info: std::ptr::null(),
        };
        let create_info = VkComputePipelineCreateInfo {
            s_type: VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            stage,
            layout,
            base_pipeline_handle: Default::default(),
            base_pipeline_index: -1,
        };
        let pipeline_cache = match desc.pipeline_cache {
            Some(cache) => self.pipeline_cache_raw(cache)?,
            None => VkPipelineCache::default(),
        };
        let mut raw: VkPipeline = Default::default();
        // SAFETY: device is valid, create info references live locals, and
        // the shader module remains alive through pipeline creation.
        let result = unsafe {
            (self.create_compute_pipelines_fn)(
                self.raw_device,
                pipeline_cache,
                1,
                &create_info,
                std::ptr::null(),
                &mut raw,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateComputePipelines failed with VkResult {result}"
            )));
        }
        self.compute_pipelines
            .lock()
            .insert(handle, NativePipeline { raw });
        Ok(())
    }

    fn destroy_compute_pipeline(&self, handle: ComputePipelineHandle) -> Result<(), RhiError> {
        let pipeline = self
            .compute_pipelines
            .lock()
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("compute pipeline"))?;
        // SAFETY: pipeline was created by this device and is no longer used by
        // submitted command buffers.
        unsafe {
            (self.destroy_pipeline_fn)(self.raw_device, pipeline.raw, std::ptr::null());
        }
        Ok(())
    }

    fn command_set_graphics_pipeline(
        &self,
        list: CommandListHandle,
        pipeline: GraphicsPipelineHandle,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_pipeline = self.graphics_pipeline_native(pipeline)?;
        // SAFETY: command buffer is recording and pipeline is live.
        unsafe {
            (self.cmd_bind_pipeline_fn)(raw_cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, raw_pipeline);
        }
        Ok(())
    }

    fn command_set_compute_pipeline(
        &self,
        list: CommandListHandle,
        pipeline: ComputePipelineHandle,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_pipeline = self.compute_pipeline_native(pipeline)?;
        // SAFETY: command buffer is recording and pipeline is live.
        unsafe {
            (self.cmd_bind_pipeline_fn)(raw_cmd, VK_PIPELINE_BIND_POINT_COMPUTE, raw_pipeline);
        }
        Ok(())
    }

    fn command_bind_binding_set(
        &self,
        list: CommandListHandle,
        encoder: EncoderKind,
        layout: PipelineLayoutHandle,
        group: u32,
        set: BindingSetHandle,
        dynamic_offsets: &[u32],
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_layout = self.pipeline_layout_raw(layout)?;
        let bind_point = match encoder {
            EncoderKind::RenderPass => VK_PIPELINE_BIND_POINT_GRAPHICS,
            EncoderKind::Compute => VK_PIPELINE_BIND_POINT_COMPUTE,
            EncoderKind::Transfer => {
                return Err(RhiError::InvalidArgument(
                    "cannot bind descriptor sets in a transfer encoder".to_string(),
                ));
            }
        };
        if group >= 4 {
            return Err(RhiError::InvalidArgument(format!(
                "binding group {group} exceeds four physical binding groups"
            )));
        }
        let binding_set = self.binding_set_native(set)?;
        let raw_set = binding_set.sets[group as usize];
        // SAFETY: command buffer is recording; set and layout are live.
        unsafe {
            (self.cmd_bind_descriptor_sets_fn)(
                raw_cmd,
                bind_point,
                raw_layout,
                group,
                1,
                &raw_set,
                dynamic_offsets.len() as u32,
                if dynamic_offsets.is_empty() {
                    std::ptr::null()
                } else {
                    dynamic_offsets.as_ptr()
                },
            );
        }
        Ok(())
    }

    fn command_push_constants(
        &self,
        list: CommandListHandle,
        layout: PipelineLayoutHandle,
        stages: ShaderStageFlags,
        offset: u32,
        data: &[u8],
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_layout = self.pipeline_layout_raw(layout)?;
        let stage_flags = vk_shader_stage_flags(stages);
        if stage_flags == 0 {
            return Err(RhiError::InvalidArgument(
                "push constants require a non-empty shader stage mask".to_string(),
            ));
        }
        let size = u32::try_from(data.len()).map_err(|_| {
            RhiError::InvalidArgument("push constant data exceeds u32 size".to_string())
        })?;
        // SAFETY: command buffer is recording and data is valid for `size`
        // bytes.
        unsafe {
            (self.cmd_push_constants_fn)(
                raw_cmd,
                raw_layout,
                stage_flags,
                offset,
                size,
                data.as_ptr().cast(),
            );
        }
        Ok(())
    }

    fn command_set_vertex_buffer(
        &self,
        list: CommandListHandle,
        slot: u32,
        buffer: BufferHandle,
        offset: u64,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_buffer = self.raw_buffer_handle(buffer)?;
        self.note_command_buffer_buffer(list, buffer);
        let offsets = [offset];
        // SAFETY: command buffer is recording and buffer is live.
        unsafe {
            (self.cmd_bind_vertex_buffers_fn)(raw_cmd, slot, 1, &raw_buffer, offsets.as_ptr());
        }
        Ok(())
    }

    fn command_set_index_buffer(
        &self,
        list: CommandListHandle,
        buffer: BufferHandle,
        offset: u64,
        format: IndexFormat,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_buffer = self.raw_buffer_handle(buffer)?;
        self.note_command_buffer_buffer(list, buffer);
        // SAFETY: command buffer is recording and buffer is live.
        unsafe {
            (self.cmd_bind_index_buffer_fn)(raw_cmd, raw_buffer, offset, vk_index_type(format));
        }
        Ok(())
    }

    fn command_set_viewport(
        &self,
        list: CommandListHandle,
        viewport: Viewport,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let vk_viewport = VkViewport {
            x: viewport.x,
            y: viewport.y,
            width: viewport.width,
            height: viewport.height,
            min_depth: viewport.min_depth,
            max_depth: viewport.max_depth,
        };
        // SAFETY: command buffer is recording and viewport is a valid local.
        unsafe {
            (self.cmd_set_viewport_fn)(raw_cmd, 0, 1, &vk_viewport);
        }
        Ok(())
    }

    fn command_set_scissor(
        &self,
        list: CommandListHandle,
        scissor: Rect2D,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let vk_scissor = VkRect2D {
            offset: VkOffset2D {
                x: scissor.x,
                y: scissor.y,
            },
            extent: VkExtent2D {
                width: scissor.width,
                height: scissor.height,
            },
        };
        // SAFETY: command buffer is recording and scissor is a valid local.
        unsafe {
            (self.cmd_set_scissor_fn)(raw_cmd, 0, 1, &vk_scissor);
        }
        Ok(())
    }

    fn command_draw(
        &self,
        list: CommandListHandle,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        // SAFETY: command buffer is recording inside a render pass.
        unsafe {
            (self.cmd_draw_fn)(
                raw_cmd,
                vertex_count,
                instance_count,
                first_vertex,
                first_instance,
            );
        }
        Ok(())
    }

    fn command_draw_indexed(
        &self,
        list: CommandListHandle,
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        base_vertex: i32,
        first_instance: u32,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        // SAFETY: command buffer is recording inside a render pass.
        unsafe {
            (self.cmd_draw_indexed_fn)(
                raw_cmd,
                index_count,
                instance_count,
                first_index,
                base_vertex,
                first_instance,
            );
        }
        Ok(())
    }

    fn command_draw_indirect(
        &self,
        list: CommandListHandle,
        buffer: BufferHandle,
        offset: u64,
        indexed: bool,
    ) -> Result<(), RhiError> {
        let stride = if indexed { 20 } else { 16 };
        self.command_draw_indirect_batch(list, buffer, offset, 1, stride, indexed)
    }

    fn command_draw_indirect_batch(
        &self,
        list: CommandListHandle,
        buffer: BufferHandle,
        offset: u64,
        count: u32,
        stride: u32,
        indexed: bool,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_buffer = self.raw_buffer_handle(buffer)?;
        self.note_command_buffer_buffer(list, buffer);
        // SAFETY: command buffer is recording and argument buffer is live.
        unsafe {
            if indexed {
                (self.cmd_draw_indexed_indirect_fn)(raw_cmd, raw_buffer, offset, count, stride);
            } else {
                (self.cmd_draw_indirect_fn)(raw_cmd, raw_buffer, offset, count, stride);
            }
        }
        Ok(())
    }

    fn command_dispatch(
        &self,
        list: CommandListHandle,
        x: u32,
        y: u32,
        z: u32,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        // SAFETY: command buffer is recording inside a compute encoder.
        unsafe {
            (self.cmd_dispatch_fn)(raw_cmd, x, y, z);
        }
        Ok(())
    }

    fn command_dispatch_indirect(
        &self,
        list: CommandListHandle,
        buffer: BufferHandle,
        offset: u64,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_buffer = self.raw_buffer_handle(buffer)?;
        self.note_command_buffer_buffer(list, buffer);
        // SAFETY: command buffer is recording and argument buffer is live.
        unsafe {
            (self.cmd_dispatch_indirect_fn)(raw_cmd, raw_buffer, offset);
        }
        Ok(())
    }

    fn create_query_pool(
        &self,
        handle: QueryPoolHandle,
        desc: &QueryPoolDesc,
    ) -> Result<(), RhiError> {
        let query_type = match desc.query_type {
            QueryType::Timestamp => VK_QUERY_TYPE_TIMESTAMP,
            QueryType::Occlusion => VK_QUERY_TYPE_OCCLUSION,
            QueryType::PipelineStatistics => {
                if !self.has_core_feature(CORE_FEATURE_PIPELINE_STATISTICS_QUERY) {
                    return Err(RhiError::UnsupportedFeature {
                        feature: "Vulkan pipeline statistics queries",
                    });
                }
                VK_QUERY_TYPE_PIPELINE_STATISTICS
            }
        };
        let pipeline_statistics = if desc.query_type == QueryType::PipelineStatistics {
            desc.pipeline_statistics.bits()
        } else {
            0
        };
        let create_info = VkQueryPoolCreateInfo {
            s_type: VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            query_type,
            query_count: desc.count,
            pipeline_statistics,
        };
        let mut raw: VkQueryPool = Default::default();
        // SAFETY: device is valid, create info is live, and output is valid.
        let result = unsafe {
            (self.create_query_pool_fn)(self.raw_device, &create_info, std::ptr::null(), &mut raw)
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateQueryPool failed with VkResult {result}"
            )));
        }
        self.query_pools.lock().insert(
            handle,
            NativeQueryPool {
                raw,
                statistic_count: desc.pipeline_statistics.count() as usize,
            },
        );
        Ok(())
    }

    fn destroy_query_pool(&self, handle: QueryPoolHandle) -> Result<(), RhiError> {
        let pool = self
            .query_pools
            .lock()
            .remove(&handle)
            .ok_or(RhiError::InvalidHandle("query pool"))?;
        // SAFETY: query pool was created by this device and is no longer used.
        unsafe {
            (self.destroy_query_pool_fn)(self.raw_device, pool.raw, std::ptr::null());
        }
        Ok(())
    }

    fn reset_query_pool(
        &self,
        handle: QueryPoolHandle,
        first_query: u32,
        count: u32,
    ) -> Result<(), RhiError> {
        let Some(reset) = self.reset_query_pool_fn else {
            return Err(RhiError::UnsupportedFeature {
                feature: "Vulkan host query reset",
            });
        };
        if !self.host_query_reset {
            return Err(RhiError::UnsupportedFeature {
                feature: "Vulkan host query reset",
            });
        }
        let raw = self.query_pool_raw(handle)?;
        // SAFETY: query pool belongs to this device and the range was
        // validated by the core RHI layer.
        unsafe { reset(self.raw_device, raw, first_query, count) };
        Ok(())
    }

    fn query_pool_results(
        &self,
        handle: QueryPoolHandle,
        first_query: u32,
        count: u32,
    ) -> Result<Option<Vec<Option<u64>>>, RhiError> {
        let raw = self.query_pool_raw(handle)?;
        let count_usize = count as usize;
        let mut data = vec![0u64; count_usize.saturating_mul(2)];
        let byte_len = data.len() * size_of::<u64>();
        let stride = (2 * size_of::<u64>()) as u64;
        // SAFETY: query pool belongs to this device, output buffer is large
        // enough for count entries (result + availability each), and the
        // supported query types have single 64-bit results.
        let result = unsafe {
            (self.get_query_pool_results_fn)(
                self.raw_device,
                raw,
                first_query,
                count,
                byte_len,
                data.as_mut_ptr().cast(),
                stride,
                VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT,
            )
        };
        if result != VK_SUCCESS && result != VK_NOT_READY {
            return Err(RhiError::BackendInitFailed(format!(
                "vkGetQueryPoolResults failed with VkResult {result}"
            )));
        }
        let mut results = Vec::with_capacity(count_usize);
        for index in 0..count_usize {
            // With 64-bit results each query slot is a 64-bit result followed
            // by a 64-bit availability value (VkBool32 0/1). When some queries
            // are unavailable, drivers may leave non-boolean garbage in the
            // other slots and return VK_NOT_READY, so only accept the exact
            // available value.
            let available = data[index * 2 + 1] == 1;
            results.push(available.then_some(data[index * 2]));
        }
        Ok(Some(results))
    }

    fn query_pool_statistics_results(
        &self,
        handle: QueryPoolHandle,
        first_query: u32,
        count: u32,
    ) -> Result<Option<Vec<Option<Vec<u64>>>>, RhiError> {
        let (raw, statistic_count) = self
            .query_pools
            .lock()
            .get(&handle)
            .map(|pool| (pool.raw, pool.statistic_count))
            .ok_or(RhiError::InvalidHandle("query pool"))?;
        if statistic_count == 0 {
            return Err(RhiError::InvalidArgument(
                "query pool is not a pipeline statistics pool".to_string(),
            ));
        }
        let count_usize = count as usize;
        let values_per_query = statistic_count + 1;
        let mut data = vec![0u32; count_usize.saturating_mul(values_per_query)];
        let byte_len = data.len() * size_of::<u32>();
        let stride = (values_per_query * size_of::<u32>()) as u64;
        // SAFETY: query pool belongs to this device, output buffer is large
        // enough for count entries (statistics values + availability each),
        // and pipeline statistics results are 32-bit counters.
        let result = unsafe {
            (self.get_query_pool_results_fn)(
                self.raw_device,
                raw,
                first_query,
                count,
                byte_len,
                data.as_mut_ptr().cast(),
                stride,
                VK_QUERY_RESULT_WITH_AVAILABILITY_BIT,
            )
        };
        if result != VK_SUCCESS && result != VK_NOT_READY {
            return Err(RhiError::BackendInitFailed(format!(
                "vkGetQueryPoolResults failed with VkResult {result}"
            )));
        }
        let mut results = Vec::with_capacity(count_usize);
        for index in 0..count_usize {
            let base = index * values_per_query;
            let available = data[base + statistic_count] != 0;
            let values = if available {
                Some(
                    data[base..base + statistic_count]
                        .iter()
                        .map(|&value| u64::from(value))
                        .collect(),
                )
            } else {
                None
            };
            results.push(values);
        }
        Ok(Some(results))
    }

    fn command_write_timestamp(
        &self,
        list: CommandListHandle,
        pool: QueryPoolHandle,
        query: u32,
        stage: resonate_rhi::PipelineStage,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_pool = self.query_pool_raw(pool)?;
        let stage_mask = if stage.bits() == resonate_rhi::PipelineStage::ALL_COMMANDS.bits() {
            VK_PIPELINE_STAGE_ALL_COMMANDS_BIT
        } else {
            vk_pipeline_stage(stage)
        };
        if stage_mask == 0 || stage_mask.count_ones() != 1 {
            return Err(RhiError::InvalidArgument(
                "write_timestamp requires a single Vulkan pipeline stage".to_string(),
            ));
        }
        // SAFETY: command buffer is recording; query pool and stage are valid.
        unsafe {
            (self.cmd_write_timestamp_fn)(raw_cmd, stage_mask, raw_pool, query);
        }
        Ok(())
    }

    fn command_begin_query(
        &self,
        list: CommandListHandle,
        pool: QueryPoolHandle,
        query: u32,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_pool = self.query_pool_raw(pool)?;
        // SAFETY: command buffer is recording; query pool is live.
        unsafe {
            (self.cmd_begin_query_fn)(raw_cmd, raw_pool, query, 0);
        }
        Ok(())
    }

    fn command_end_query(
        &self,
        list: CommandListHandle,
        pool: QueryPoolHandle,
        query: u32,
    ) -> Result<(), RhiError> {
        let raw_cmd = self.command_buffer_for(list)?;
        let raw_pool = self.query_pool_raw(pool)?;
        // SAFETY: command buffer is recording; query pool is live.
        unsafe {
            (self.cmd_end_query_fn)(raw_cmd, raw_pool, query);
        }
        Ok(())
    }

    fn command_begin_debug_label(
        &self,
        list: CommandListHandle,
        label: &str,
    ) -> Result<(), RhiError> {
        let Some(begin) = self.cmd_begin_debug_utils_label_fn else {
            return Ok(());
        };
        let raw_cmd = self.command_buffer_for(list)?;
        let label = debug_label_cstring(label)?;
        let info = debug_label_info(&label);
        // SAFETY: command buffer is recording and the label info points to a
        // live NUL-terminated string for the duration of the call.
        unsafe { begin(raw_cmd, &info) };
        Ok(())
    }

    fn command_insert_debug_label(
        &self,
        list: CommandListHandle,
        label: &str,
    ) -> Result<(), RhiError> {
        let Some(insert) = self.cmd_insert_debug_utils_label_fn else {
            return Ok(());
        };
        let raw_cmd = self.command_buffer_for(list)?;
        let label = debug_label_cstring(label)?;
        let info = debug_label_info(&label);
        // SAFETY: command buffer is recording and the label info points to a
        // live NUL-terminated string for the duration of the call.
        unsafe { insert(raw_cmd, &info) };
        Ok(())
    }

    fn command_end_debug_label(&self, list: CommandListHandle) -> Result<(), RhiError> {
        let Some(end) = self.cmd_end_debug_utils_label_fn else {
            return Ok(());
        };
        let raw_cmd = self.command_buffer_for(list)?;
        // SAFETY: command buffer is recording with a matching open label
        // scope validated by the core RHI layer.
        unsafe { end(raw_cmd) };
        Ok(())
    }
}

fn debug_label_cstring(label: &str) -> Result<CString, RhiError> {
    CString::new(label)
        .map_err(|_| RhiError::InvalidArgument("debug label contains NUL".to_string()))
}

fn debug_label_info(label: &CString) -> VkDebugUtilsLabelEXT {
    VkDebugUtilsLabelEXT {
        s_type: VK_STRUCTURE_TYPE_DEBUG_UTILS_LABEL_EXT,
        p_next: std::ptr::null(),
        p_label_name: label.as_ptr(),
        color: [0.0, 0.0, 0.0, 1.0],
    }
}

impl VulkanDevice {
    fn pipeline_cache_raw(&self, handle: PipelineCacheHandle) -> Result<VkPipelineCache, RhiError> {
        self.pipeline_caches
            .lock()
            .get(&handle)
            .map(|cache| cache.raw)
            .ok_or(RhiError::InvalidHandle("pipeline cache"))
    }

    fn query_pool_raw(&self, handle: QueryPoolHandle) -> Result<VkQueryPool, RhiError> {
        self.query_pools
            .lock()
            .get(&handle)
            .map(|pool| pool.raw)
            .ok_or(RhiError::InvalidHandle("query pool"))
    }

    fn command_buffer_for(&self, list: CommandListHandle) -> Result<VkCommandBuffer, RhiError> {
        self.command_lists
            .lock()
            .get(&list)
            .map(|list| list.raw)
            .ok_or(RhiError::InvalidHandle("command list"))
    }

    fn shader_module_native(
        &self,
        handle: ShaderModuleHandle,
    ) -> Result<NativeShaderModule, RhiError> {
        self.shader_modules
            .lock()
            .get(&handle)
            .cloned()
            .ok_or(RhiError::InvalidHandle("shader module"))
    }

    fn pipeline_layout_raw(
        &self,
        handle: PipelineLayoutHandle,
    ) -> Result<VkPipelineLayout, RhiError> {
        self.pipeline_layouts
            .lock()
            .get(&handle)
            .map(|layout| layout.raw)
            .ok_or(RhiError::InvalidHandle("pipeline layout"))
    }

    fn binding_set_native(&self, handle: BindingSetHandle) -> Result<NativeBindingSet, RhiError> {
        self.binding_sets
            .lock()
            .get(&handle)
            .cloned()
            .ok_or(RhiError::InvalidHandle("binding set"))
    }

    fn graphics_pipeline_native(
        &self,
        handle: GraphicsPipelineHandle,
    ) -> Result<VkPipeline, RhiError> {
        self.graphics_pipelines
            .lock()
            .get(&handle)
            .map(|pipeline| pipeline.raw)
            .ok_or(RhiError::InvalidHandle("graphics pipeline"))
    }

    fn compute_pipeline_native(
        &self,
        handle: ComputePipelineHandle,
    ) -> Result<VkPipeline, RhiError> {
        self.compute_pipelines
            .lock()
            .get(&handle)
            .map(|pipeline| pipeline.raw)
            .ok_or(RhiError::InvalidHandle("compute pipeline"))
    }

    fn raw_buffer_handle(&self, handle: BufferHandle) -> Result<VkBuffer, RhiError> {
        self.buffers
            .lock()
            .get(&handle)
            .map(|buffer| buffer.raw)
            .ok_or(RhiError::InvalidHandle("buffer"))
    }

    fn raw_image_handle(
        &self,
        handle: TextureHandle,
    ) -> Result<(VkImage, TextureFormat), RhiError> {
        self.images
            .lock()
            .get(&handle)
            .map(|image| (image.raw, image.format))
            .ok_or(RhiError::InvalidHandle("texture"))
    }

    fn fence_native(&self, handle: FenceHandle) -> Result<NativeFence, RhiError> {
        let fences = self.fences.lock();
        fences
            .get(&handle)
            .map(|fence| match *fence {
                NativeFence::Binary(raw) => NativeFence::Binary(raw),
                NativeFence::Timeline(raw) => NativeFence::Timeline(raw),
            })
            .ok_or(RhiError::InvalidHandle("fence"))
    }

    fn surface_raw_handle(&self, handle: SurfaceHandle) -> Result<VkSurfaceKHR, RhiError> {
        self.surfaces
            .lock()
            .get(&handle)
            .map(|surface| surface.raw)
            .ok_or(RhiError::InvalidHandle("surface"))
    }

    fn swapchain_native(&self, handle: SwapchainHandle) -> Result<NativeSwapchain, RhiError> {
        self.swapchains
            .lock()
            .get(&handle)
            .cloned()
            .ok_or(RhiError::InvalidHandle("swapchain"))
    }

    fn wait_device_idle(&self) -> Result<(), RhiError> {
        // SAFETY: device is live.
        let result = unsafe { (self.device_wait_idle_fn)(self.raw_device) };
        if result == VK_SUCCESS {
            Ok(())
        } else {
            Err(RhiError::BackendInitFailed(format!(
                "vkDeviceWaitIdle failed with VkResult {result}"
            )))
        }
    }

    fn create_binary_semaphore(&self) -> Result<VkSemaphore, RhiError> {
        let create_info = VkSemaphoreCreateInfo {
            s_type: VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
        };
        let mut raw: VkSemaphore = Default::default();
        // SAFETY: device is live and create info references a live local.
        let result = unsafe {
            (self.create_semaphore_fn)(self.raw_device, &create_info, std::ptr::null(), &mut raw)
        };
        if result == VK_SUCCESS {
            Ok(raw)
        } else {
            Err(RhiError::BackendInitFailed(format!(
                "vkCreateSemaphore failed with VkResult {result}"
            )))
        }
    }

    fn destroy_binary_semaphores(&self, semaphores: Vec<VkSemaphore>) {
        for semaphore in semaphores {
            // SAFETY: semaphore belongs to this device and is no longer used.
            unsafe {
                (self.destroy_semaphore_fn)(self.raw_device, semaphore, std::ptr::null());
            }
        }
    }

    fn ensure_surface_presentable(&self, raw_surface: VkSurfaceKHR) -> Result<(), RhiError> {
        let Some(get_support) = self.inner.get_surface_support else {
            return Err(RhiError::UnsupportedFeature {
                feature: "Vulkan surface queue queries",
            });
        };
        let mut supported = 0u32;
        // SAFETY: physical device and surface are live.
        let result = unsafe {
            get_support(
                self.physical_device,
                self.queue_family_index,
                raw_surface,
                &mut supported,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkGetPhysicalDeviceSurfaceSupportKHR failed with VkResult {result}"
            )));
        }
        if supported == 0 {
            return Err(RhiError::UnsupportedFeature {
                feature: "Vulkan queue family cannot present to surface",
            });
        }
        Ok(())
    }

    fn query_surface_capabilities(
        &self,
        raw_surface: VkSurfaceKHR,
    ) -> Result<crate::ffi::VkSurfaceCapabilitiesKHR, RhiError> {
        let get_capabilities =
            self.inner
                .get_surface_capabilities
                .ok_or(RhiError::UnsupportedFeature {
                    feature: "Vulkan surface capabilities",
                })?;
        let mut capabilities = crate::ffi::VkSurfaceCapabilitiesKHR::default();
        // SAFETY: physical device and surface are live.
        let result =
            unsafe { get_capabilities(self.physical_device, raw_surface, &mut capabilities) };
        if result == VK_SUCCESS {
            Ok(capabilities)
        } else {
            Err(RhiError::BackendInitFailed(format!(
                "vkGetPhysicalDeviceSurfaceCapabilitiesKHR failed with VkResult {result}"
            )))
        }
    }

    fn validate_surface_format_pair(
        &self,
        raw_surface: VkSurfaceKHR,
        format: TextureFormat,
        color_space: resonate_rhi::ColorSpace,
    ) -> Result<(), RhiError> {
        let formats = self.query_surface_formats(raw_surface)?;
        let compatible = formats.iter().any(|entry| {
            if entry.format == crate::ffi::VK_FORMAT_UNDEFINED {
                return true;
            }
            texture_format_from_vk(entry.format) == Some(format)
                && color_space_from_vk(entry.color_space) == Some(color_space)
        });
        if !compatible {
            return Err(RhiError::UnsupportedSwapchainFormat(format));
        }
        Ok(())
    }

    fn query_surface_formats(
        &self,
        raw_surface: VkSurfaceKHR,
    ) -> Result<Vec<crate::ffi::VkSurfaceFormatKHR>, RhiError> {
        let get_formats = self
            .inner
            .get_surface_formats
            .ok_or(RhiError::UnsupportedFeature {
                feature: "Vulkan surface formats",
            })?;
        let mut count = 0u32;
        // SAFETY: physical device and surface are live; null array asks for
        // the format count.
        let result = unsafe {
            get_formats(
                self.physical_device,
                raw_surface,
                &mut count,
                std::ptr::null_mut(),
            )
        };
        if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
            return Err(RhiError::BackendInitFailed(format!(
                "vkGetPhysicalDeviceSurfaceFormatsKHR failed with VkResult {result}"
            )));
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut formats = vec![crate::ffi::VkSurfaceFormatKHR::default(); count as usize];
        // SAFETY: output slice has room for `count` entries.
        let result = unsafe {
            get_formats(
                self.physical_device,
                raw_surface,
                &mut count,
                formats.as_mut_ptr(),
            )
        };
        if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
            return Err(RhiError::BackendInitFailed(format!(
                "vkGetPhysicalDeviceSurfaceFormatsKHR failed with VkResult {result}"
            )));
        }
        formats.truncate(count as usize);
        Ok(formats)
    }

    fn query_surface_present_modes(&self, raw_surface: VkSurfaceKHR) -> Result<Vec<i32>, RhiError> {
        let get_present_modes =
            self.inner
                .get_surface_present_modes
                .ok_or(RhiError::UnsupportedFeature {
                    feature: "Vulkan surface present modes",
                })?;
        let mut count = 0u32;
        // SAFETY: physical device and surface are live; null array asks for
        // the present mode count.
        let result = unsafe {
            get_present_modes(
                self.physical_device,
                raw_surface,
                &mut count,
                std::ptr::null_mut(),
            )
        };
        if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
            return Err(RhiError::BackendInitFailed(format!(
                "vkGetPhysicalDeviceSurfacePresentModesKHR failed with VkResult {result}"
            )));
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        let mut modes = vec![0i32; count as usize];
        // SAFETY: output slice has room for `count` entries.
        let result = unsafe {
            get_present_modes(
                self.physical_device,
                raw_surface,
                &mut count,
                modes.as_mut_ptr(),
            )
        };
        if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
            return Err(RhiError::BackendInitFailed(format!(
                "vkGetPhysicalDeviceSurfacePresentModesKHR failed with VkResult {result}"
            )));
        }
        modes.truncate(count as usize);
        Ok(modes)
    }

    fn create_swapchain_objects(
        &self,
        info: &SwapchainInfo,
        images: &[TextureHandle],
        raw_surface: VkSurfaceKHR,
        composite_alpha: u32,
        old_swapchain: Option<VkSwapchainKHR>,
    ) -> Result<(VkSwapchainKHR, Vec<VkSemaphore>), RhiError> {
        let create_swapchain = self
            .create_swapchain_fn
            .ok_or(RhiError::UnsupportedFeature {
                feature: "Vulkan swapchain creation",
            })?;
        let get_swapchain_images =
            self.get_swapchain_images_fn
                .ok_or(RhiError::UnsupportedFeature {
                    feature: "Vulkan swapchain images",
                })?;
        let destroy_swapchain = self
            .destroy_swapchain_fn
            .ok_or(RhiError::UnsupportedFeature {
                feature: "Vulkan swapchain destruction",
            })?;
        let create_info = VkSwapchainCreateInfoKHR {
            s_type: VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
            p_next: std::ptr::null(),
            flags: 0,
            surface: raw_surface,
            min_image_count: info.image_count,
            image_format: vk_format(info.format)?,
            image_color_space: vk_color_space(info.color_space),
            image_extent: crate::ffi::VkExtent2D {
                width: info.width,
                height: info.height,
            },
            image_array_layers: 1,
            image_usage: vk_image_usage(info.usage),
            image_sharing_mode: VK_SHARING_MODE_EXCLUSIVE,
            queue_family_index_count: 0,
            p_queue_family_indices: std::ptr::null(),
            pre_transform: VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR,
            composite_alpha,
            present_mode: vk_present_mode(info.present_mode),
            clipped: 1,
            old_swapchain: old_swapchain.unwrap_or_default(),
        };
        let mut raw_swapchain: VkSwapchainKHR = Default::default();
        // SAFETY: device and surface are live; create info references live
        // locals and the output pointer is valid.
        let result = unsafe {
            create_swapchain(
                self.raw_device,
                &create_info,
                std::ptr::null(),
                &mut raw_swapchain,
            )
        };
        if result != VK_SUCCESS {
            return Err(RhiError::BackendInitFailed(format!(
                "vkCreateSwapchainKHR failed with VkResult {result}"
            )));
        }
        let mut render_finished_semaphores = Vec::with_capacity(images.len());
        for _ in 0..images.len() {
            match self.create_binary_semaphore() {
                Ok(semaphore) => render_finished_semaphores.push(semaphore),
                Err(error) => {
                    // SAFETY: swapchain and semaphores were created above and
                    // are not published.
                    unsafe {
                        destroy_swapchain(self.raw_device, raw_swapchain, std::ptr::null());
                    }
                    self.destroy_binary_semaphores(render_finished_semaphores);
                    return Err(error);
                }
            }
        }

        let cleanup = |raw_swapchain: VkSwapchainKHR,
                       render_finished_semaphores: &[VkSemaphore]| {
            // SAFETY: swapchain and semaphores were created above and are not
            // published.
            unsafe {
                destroy_swapchain(self.raw_device, raw_swapchain, std::ptr::null());
                for &semaphore in render_finished_semaphores {
                    (self.destroy_semaphore_fn)(self.raw_device, semaphore, std::ptr::null());
                }
            }
        };

        let mut count = 0u32;
        // SAFETY: swapchain is live; null array asks for the image count.
        let result = unsafe {
            get_swapchain_images(
                self.raw_device,
                raw_swapchain,
                &mut count,
                std::ptr::null_mut(),
            )
        };
        if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
            cleanup(raw_swapchain, &render_finished_semaphores);
            return Err(RhiError::BackendInitFailed(format!(
                "vkGetSwapchainImagesKHR failed with VkResult {result}"
            )));
        }
        if count as usize != images.len() {
            cleanup(raw_swapchain, &render_finished_semaphores);
            return Err(RhiError::BackendInitFailed(format!(
                "Vulkan swapchain created {count} images, expected {}",
                images.len()
            )));
        }
        let mut raw_images = vec![VkImage::default(); count as usize];
        // SAFETY: output slice has room for `count` entries.
        let result = unsafe {
            get_swapchain_images(
                self.raw_device,
                raw_swapchain,
                &mut count,
                raw_images.as_mut_ptr(),
            )
        };
        if result != VK_SUCCESS && result != crate::ffi::VK_INCOMPLETE {
            cleanup(raw_swapchain, &render_finished_semaphores);
            return Err(RhiError::BackendInitFailed(format!(
                "vkGetSwapchainImagesKHR failed with VkResult {result}"
            )));
        }
        raw_images.truncate(count as usize);
        if raw_images.len() != images.len() {
            cleanup(raw_swapchain, &render_finished_semaphores);
            return Err(RhiError::BackendInitFailed(format!(
                "Vulkan swapchain returned {} images, expected {}",
                raw_images.len(),
                images.len()
            )));
        }

        {
            let mut image_map = self.images.lock();
            if images.iter().any(|handle| image_map.contains_key(handle)) {
                drop(image_map);
                cleanup(raw_swapchain, &render_finished_semaphores);
                return Err(RhiError::BackendInitFailed(
                    "Vulkan swapchain image handle is already registered".to_string(),
                ));
            }
            for (&handle, &raw_image) in images.iter().zip(raw_images.iter()) {
                image_map.insert(
                    handle,
                    NativeImage {
                        raw: raw_image,
                        allocation: None,
                        allocation_size: 0,
                        memory_type_index: u32::MAX,
                        format: info.format,
                        dimension: TextureDimension::D2,
                        width: info.width,
                        height: info.height,
                        depth_or_layers: 1,
                        owned: false,
                        owns_allocation: false,
                        explicit_allocation: None,
                        needs_initial_transition: true,
                    },
                );
            }
        }
        Ok((raw_swapchain, render_finished_semaphores))
    }

    fn semaphore_value(&self, raw: VkSemaphore) -> Result<u64, RhiError> {
        let Some(get_semaphore_counter_value) = self.get_semaphore_counter_value_fn else {
            return Err(RhiError::UnsupportedFeature {
                feature: "timeline semaphores",
            });
        };
        let mut value = 0u64;
        // SAFETY: timeline semaphore belongs to this device.
        let result = unsafe { get_semaphore_counter_value(self.raw_device, raw, &mut value) };
        if result == VK_SUCCESS {
            Ok(value)
        } else {
            Err(RhiError::BackendInitFailed(format!(
                "vkGetSemaphoreCounterValue failed with VkResult {result}"
            )))
        }
    }
}
