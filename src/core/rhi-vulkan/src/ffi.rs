#![allow(non_camel_case_types)]
#![allow(dead_code)]

//! Minimal raw Vulkan FFI declarations used by the backend.
//!
//! The project intentionally wraps the Vulkan ABI directly through the
//! platform dynamic loader instead of depending on a third-party binding
//! crate. Only structures and entry points needed by the backend are
//! declared here; all handles are opaque pointer-sized values matching the
//! Vulkan C ABI on the current pointer width.

use std::ffi::{c_char, c_void};

pub(crate) type VkInstance = *mut c_void;
pub(crate) type VkPhysicalDevice = *mut c_void;
pub(crate) type VkDevice = *mut c_void;
pub(crate) type VkQueue = *mut c_void;

#[cfg(target_pointer_width = "64")]
pub(crate) type VkNonDispatchable = *mut c_void;
#[cfg(not(target_pointer_width = "64"))]
pub(crate) type VkNonDispatchable = u64;

pub(crate) type VkBuffer = VkNonDispatchable;
pub(crate) type VkDeviceMemory = VkNonDispatchable;
pub(crate) type VkImage = VkNonDispatchable;
pub(crate) type VkImageView = VkNonDispatchable;
pub(crate) type VkSampler = VkNonDispatchable;
pub(crate) type VkCommandPool = VkNonDispatchable;
pub(crate) type VkCommandBuffer = *mut c_void;
pub(crate) type VkFence = VkNonDispatchable;
pub(crate) type VkSemaphore = VkNonDispatchable;
pub(crate) type VkRenderPass = VkNonDispatchable;
pub(crate) type VkFramebuffer = VkNonDispatchable;
pub(crate) type VkSurfaceKHR = VkNonDispatchable;
pub(crate) type VkSwapchainKHR = VkNonDispatchable;
pub(crate) type VkShaderModule = VkNonDispatchable;
pub(crate) type VkDescriptorSetLayout = VkNonDispatchable;
pub(crate) type VkPipelineLayout = VkNonDispatchable;
pub(crate) type VkDescriptorPool = VkNonDispatchable;
pub(crate) type VkDescriptorSet = VkNonDispatchable;
pub(crate) type VkPipeline = VkNonDispatchable;
pub(crate) type VkPipelineCache = VkNonDispatchable;
pub(crate) type VkQueryPool = VkNonDispatchable;
pub(crate) type VkDebugUtilsMessengerEXT = VkNonDispatchable;

#[cfg(target_pointer_width = "64")]
pub(crate) fn handle_to_ptr(handle: VkNonDispatchable) -> *mut c_void {
    handle
}

#[cfg(not(target_pointer_width = "64"))]
pub(crate) fn handle_to_ptr(handle: VkNonDispatchable) -> *mut c_void {
    handle as usize as *mut c_void
}

pub(crate) type VkResult = i32;
pub(crate) const VK_SUCCESS: VkResult = 0;
pub(crate) const VK_NOT_READY: VkResult = 1;
pub(crate) const VK_TIMEOUT: VkResult = 2;
pub(crate) const VK_INCOMPLETE: VkResult = 5;
pub(crate) const VK_ERROR_EXTENSION_NOT_PRESENT: VkResult = -7;
pub(crate) const VK_ERROR_INCOMPATIBLE_DRIVER: VkResult = -9;
pub(crate) const VK_ERROR_OUT_OF_DATE_KHR: VkResult = -1_000_001_004;
pub(crate) const VK_SUBOPTIMAL_KHR: VkResult = 1_000_001_003;

pub(crate) const VK_STRUCTURE_TYPE_APPLICATION_INFO: u32 = 0;
pub(crate) const VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO: u32 = 1;
pub(crate) const VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO: u32 = 2;
pub(crate) const VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO: u32 = 3;
pub(crate) const VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO: u32 = 5;
pub(crate) const VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE: u32 = 6;
pub(crate) const VK_STRUCTURE_TYPE_FENCE_CREATE_INFO: u32 = 8;
pub(crate) const VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO: u32 = 9;
pub(crate) const VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO: u32 = 11;
pub(crate) const VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO: u32 =
    1_000_161_000;
pub(crate) const VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT: u32 = 0x0000_0004;
pub(crate) const VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO: u32 = 14;
pub(crate) const VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO: u32 = 15;
pub(crate) const VK_STRUCTURE_TYPE_SAMPLER_CREATE_INFO: u32 = 31;
pub(crate) const VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO: u32 = 39;
pub(crate) const VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO: u32 = 40;
pub(crate) const VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO: u32 = 42;
pub(crate) const VK_STRUCTURE_TYPE_SUBMIT_INFO: u32 = 4;
pub(crate) const VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER: u32 = 44;
pub(crate) const VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER: u32 = 45;
pub(crate) const VK_STRUCTURE_TYPE_MEMORY_BARRIER: u32 = 46;
pub(crate) const VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO: u32 = 37;
pub(crate) const VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO: u32 = 38;
pub(crate) const VK_STRUCTURE_TYPE_PIPELINE_CACHE_CREATE_INFO: u32 = 17;
pub(crate) const VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO: u32 = 43;
pub(crate) const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_1_FEATURES: u32 = 49;
pub(crate) const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_VULKAN_1_2_FEATURES: u32 = 51;
pub(crate) const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2: u32 = 1_000_059_001;
pub(crate) const VK_STRUCTURE_TYPE_ATTACHMENT_DESCRIPTION_2: u32 = 1_000_109_000;
pub(crate) const VK_STRUCTURE_TYPE_ATTACHMENT_REFERENCE_2: u32 = 1_000_109_001;
pub(crate) const VK_STRUCTURE_TYPE_SUBPASS_DESCRIPTION_2: u32 = 1_000_109_002;
pub(crate) const VK_STRUCTURE_TYPE_SUBPASS_DEPENDENCY_2: u32 = 1_000_109_003;
pub(crate) const VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO_2: u32 = 1_000_109_004;
pub(crate) const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DEPTH_STENCIL_RESOLVE_PROPERTIES: u32 =
    1_000_199_000;
pub(crate) const VK_STRUCTURE_TYPE_SUBPASS_DESCRIPTION_DEPTH_STENCIL_RESOLVE: u32 = 1_000_199_001;
pub(crate) const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2: u32 = 1_000_059_000;
pub(crate) const VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO: u32 = 1_000_207_002;
pub(crate) const VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO: u32 = 1_000_207_003;
pub(crate) const VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO: u32 = 1_000_207_004;
pub(crate) const VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO: u32 = 12;
pub(crate) const VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO: u32 = 16;
pub(crate) const VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO: u32 = 18;
pub(crate) const VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO: u32 = 19;
pub(crate) const VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO: u32 = 20;
pub(crate) const VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO: u32 = 22;
pub(crate) const VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO: u32 = 23;
pub(crate) const VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO: u32 = 24;
pub(crate) const VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO: u32 = 25;
pub(crate) const VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO: u32 = 26;
pub(crate) const VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO: u32 = 27;
pub(crate) const VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO: u32 = 28;
pub(crate) const VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO: u32 = 29;
pub(crate) const VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO: u32 = 30;
pub(crate) const VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO: u32 = 32;
pub(crate) const VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO: u32 = 33;
pub(crate) const VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO: u32 = 34;
pub(crate) const VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET: u32 = 35;
pub(crate) const VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR: u32 = 1_000_001_000;
pub(crate) const VK_STRUCTURE_TYPE_PRESENT_INFO_KHR: u32 = 1_000_001_001;
pub(crate) const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_WAIT_FEATURES_KHR: u32 = 1_000_248_000;
pub(crate) const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_SWAPCHAIN_MAINTENANCE_1_FEATURES_KHR: u32 =
    1_000_275_000;
pub(crate) const VK_STRUCTURE_TYPE_SWAPCHAIN_PRESENT_FENCE_INFO_KHR: u32 = 1_000_275_001;
pub(crate) const VK_STRUCTURE_TYPE_PRESENT_ID_KHR: u32 = 1_000_294_000;
pub(crate) const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_ID_FEATURES_KHR: u32 = 1_000_294_001;
pub(crate) const VK_STRUCTURE_TYPE_WIN32_SURFACE_CREATE_INFO_KHR: u32 = 1_000_009_000;
pub(crate) const VK_STRUCTURE_TYPE_ANDROID_SURFACE_CREATE_INFO_KHR: u32 = 1_000_018_000;
pub(crate) const VK_STRUCTURE_TYPE_DEBUG_UTILS_LABEL_EXT: u32 = 1_000_128_002;
pub(crate) const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_PROPERTIES_2: u32 = 1_000_059_006;
pub(crate) const VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_MEMORY_BUDGET_PROPERTIES_EXT: u32 =
    1_000_237_000;
pub(crate) const VK_STRUCTURE_TYPE_DEBUG_UTILS_MESSENGER_CREATE_INFO_EXT: u32 = 1_000_128_004;

pub(crate) const VK_DEBUG_UTILS_MESSAGE_SEVERITY_VERBOSE_BIT_EXT: u32 = 1 << 0;
pub(crate) const VK_DEBUG_UTILS_MESSAGE_SEVERITY_INFO_BIT_EXT: u32 = 1 << 4;
pub(crate) const VK_DEBUG_UTILS_MESSAGE_SEVERITY_WARNING_BIT_EXT: u32 = 1 << 8;
pub(crate) const VK_DEBUG_UTILS_MESSAGE_SEVERITY_ERROR_BIT_EXT: u32 = 1 << 12;

pub(crate) const VK_DEBUG_UTILS_MESSAGE_TYPE_GENERAL_BIT_EXT: u32 = 1 << 0;
pub(crate) const VK_DEBUG_UTILS_MESSAGE_TYPE_VALIDATION_BIT_EXT: u32 = 1 << 1;
pub(crate) const VK_DEBUG_UTILS_MESSAGE_TYPE_PERFORMANCE_BIT_EXT: u32 = 1 << 2;

pub(crate) const VK_WHOLE_SIZE: u64 = u64::MAX;
pub(crate) const VK_API_VERSION_1_0: u32 = 1 << 22;
pub(crate) const VK_API_VERSION_1_1: u32 = (1 << 22) | (1 << 12);
pub(crate) const VK_API_VERSION_1_2: u32 = (1 << 22) | (2 << 12);

pub(crate) const VK_BUFFER_USAGE_TRANSFER_SRC_BIT: u32 = 1 << 0;
pub(crate) const VK_BUFFER_USAGE_TRANSFER_DST_BIT: u32 = 1 << 1;
pub(crate) const VK_BUFFER_USAGE_UNIFORM_BUFFER_BIT: u32 = 1 << 4;
pub(crate) const VK_BUFFER_USAGE_STORAGE_BUFFER_BIT: u32 = 1 << 5;
pub(crate) const VK_BUFFER_USAGE_INDEX_BUFFER_BIT: u32 = 1 << 6;
pub(crate) const VK_BUFFER_USAGE_VERTEX_BUFFER_BIT: u32 = 1 << 7;
pub(crate) const VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT: u32 = 1 << 8;

pub(crate) const VK_SHARING_MODE_EXCLUSIVE: i32 = 0;

pub(crate) const VK_QUERY_TYPE_OCCLUSION: i32 = 0;
pub(crate) const VK_QUERY_TYPE_PIPELINE_STATISTICS: i32 = 1;
pub(crate) const VK_QUERY_TYPE_TIMESTAMP: i32 = 2;
pub(crate) const VK_QUERY_RESULT_64_BIT: u32 = 1 << 0;
pub(crate) const VK_QUERY_RESULT_WAIT_BIT: u32 = 1 << 1;
pub(crate) const VK_QUERY_RESULT_WITH_AVAILABILITY_BIT: u32 = 1 << 2;
pub(crate) const VK_QUERY_CONTROL_PRECISE_BIT: u32 = 1 << 0;

pub(crate) const VK_DESCRIPTOR_TYPE_SAMPLER: i32 = 0;
pub(crate) const VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER: i32 = 1;
pub(crate) const VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE: i32 = 2;
pub(crate) const VK_DESCRIPTOR_TYPE_STORAGE_IMAGE: i32 = 3;
pub(crate) const VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER: i32 = 6;
pub(crate) const VK_DESCRIPTOR_TYPE_STORAGE_BUFFER: i32 = 7;
pub(crate) const VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC: i32 = 8;
pub(crate) const VK_DESCRIPTOR_TYPE_STORAGE_BUFFER_DYNAMIC: i32 = 9;
pub(crate) const VK_DESCRIPTOR_TYPE_INPUT_ATTACHMENT: i32 = 10;

pub(crate) const VK_SHADER_STAGE_VERTEX_BIT: u32 = 0x0000_0001;
pub(crate) const VK_SHADER_STAGE_FRAGMENT_BIT: u32 = 0x0000_0010;
pub(crate) const VK_SHADER_STAGE_COMPUTE_BIT: u32 = 0x0000_0020;

pub(crate) const VK_PIPELINE_BIND_POINT_COMPUTE: i32 = 1;

pub(crate) const VK_VERTEX_INPUT_RATE_VERTEX: i32 = 0;
pub(crate) const VK_VERTEX_INPUT_RATE_INSTANCE: i32 = 1;

pub(crate) const VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT: u32 = 0x0000_0001;
pub(crate) const VK_FORMAT_FEATURE_STORAGE_IMAGE_BIT: u32 = 0x0000_0002;
pub(crate) const VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT: u32 = 0x0000_0080;
pub(crate) const VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BLEND_BIT: u32 = 0x0000_0100;
pub(crate) const VK_FORMAT_FEATURE_DEPTH_STENCIL_ATTACHMENT_BIT: u32 = 0x0000_0200;
pub(crate) const VK_FORMAT_FEATURE_SAMPLED_IMAGE_FILTER_LINEAR_BIT: u32 = 0x0000_1000;
pub(crate) const VK_FORMAT_FEATURE_TRANSFER_SRC_BIT: u32 = 0x0000_4000;
pub(crate) const VK_FORMAT_FEATURE_TRANSFER_DST_BIT: u32 = 0x0000_8000;

pub(crate) const VK_FORMAT_UNDEFINED: i32 = 0;
pub(crate) const VK_FORMAT_R8G8B8A8_UINT: i32 = 41;
pub(crate) const VK_FORMAT_R16G16_UINT: i32 = 81;
pub(crate) const VK_FORMAT_R16G16B16A16_UINT: i32 = 95;
pub(crate) const VK_FORMAT_R32G32_UINT: i32 = 101;
pub(crate) const VK_FORMAT_R32G32B32_UINT: i32 = 104;
pub(crate) const VK_FORMAT_R32G32B32_SFLOAT: i32 = 106;
pub(crate) const VK_FORMAT_R32G32B32A32_UINT: i32 = 107;

pub(crate) const VK_PRIMITIVE_TOPOLOGY_POINT_LIST: i32 = 0;
pub(crate) const VK_PRIMITIVE_TOPOLOGY_LINE_LIST: i32 = 1;
pub(crate) const VK_PRIMITIVE_TOPOLOGY_LINE_STRIP: i32 = 2;
pub(crate) const VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST: i32 = 3;
pub(crate) const VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP: i32 = 4;

pub(crate) const VK_CULL_MODE_NONE: u32 = 0;
pub(crate) const VK_CULL_MODE_FRONT_BIT: u32 = 0x0000_0001;
pub(crate) const VK_CULL_MODE_BACK_BIT: u32 = 0x0000_0002;

pub(crate) const VK_FRONT_FACE_COUNTER_CLOCKWISE: i32 = 0;
pub(crate) const VK_FRONT_FACE_CLOCKWISE: i32 = 1;

pub(crate) const VK_POLYGON_MODE_FILL: i32 = 0;
pub(crate) const VK_POLYGON_MODE_LINE: i32 = 1;

pub(crate) const VK_BLEND_FACTOR_ZERO: i32 = 0;
pub(crate) const VK_BLEND_FACTOR_ONE: i32 = 1;
pub(crate) const VK_BLEND_FACTOR_SRC_COLOR: i32 = 2;
pub(crate) const VK_BLEND_FACTOR_ONE_MINUS_SRC_COLOR: i32 = 3;
pub(crate) const VK_BLEND_FACTOR_DST_COLOR: i32 = 4;
pub(crate) const VK_BLEND_FACTOR_ONE_MINUS_DST_COLOR: i32 = 5;
pub(crate) const VK_BLEND_FACTOR_SRC_ALPHA: i32 = 6;
pub(crate) const VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA: i32 = 7;
pub(crate) const VK_BLEND_FACTOR_DST_ALPHA: i32 = 8;
pub(crate) const VK_BLEND_FACTOR_ONE_MINUS_DST_ALPHA: i32 = 9;

pub(crate) const VK_BLEND_OP_ADD: i32 = 0;
pub(crate) const VK_BLEND_OP_SUBTRACT: i32 = 1;
pub(crate) const VK_BLEND_OP_REVERSE_SUBTRACT: i32 = 2;
pub(crate) const VK_BLEND_OP_MIN: i32 = 3;
pub(crate) const VK_BLEND_OP_MAX: i32 = 4;

pub(crate) const VK_COLOR_COMPONENT_R_BIT: u32 = 0x0000_0001;
pub(crate) const VK_COLOR_COMPONENT_G_BIT: u32 = 0x0000_0002;
pub(crate) const VK_COLOR_COMPONENT_B_BIT: u32 = 0x0000_0004;
pub(crate) const VK_COLOR_COMPONENT_A_BIT: u32 = 0x0000_0008;

pub(crate) const VK_DYNAMIC_STATE_VIEWPORT: i32 = 0;
pub(crate) const VK_DYNAMIC_STATE_SCISSOR: i32 = 1;
pub(crate) const VK_DYNAMIC_STATE_BLEND_CONSTANTS: i32 = 4;
pub(crate) const VK_DYNAMIC_STATE_DEPTH_BOUNDS: i32 = 5;
pub(crate) const VK_DYNAMIC_STATE_STENCIL_REFERENCE: i32 = 8;

pub(crate) const VK_INDEX_TYPE_UINT16: i32 = 0;
pub(crate) const VK_INDEX_TYPE_UINT32: i32 = 1;

pub(crate) const VK_PRESENT_MODE_IMMEDIATE_KHR: i32 = 0;
pub(crate) const VK_PRESENT_MODE_MAILBOX_KHR: i32 = 1;
pub(crate) const VK_PRESENT_MODE_FIFO_KHR: i32 = 2;
pub(crate) const VK_PRESENT_MODE_FIFO_RELAXED_KHR: i32 = 3;

pub(crate) const VK_COLOR_SPACE_SRGB_NONLINEAR_KHR: i32 = 0;
pub(crate) const VK_COLOR_SPACE_DISPLAY_P3_NONLINEAR_EXT: i32 = 1_000_104_001;
pub(crate) const VK_COLOR_SPACE_EXTENDED_SRGB_LINEAR_EXT: i32 = 1_000_104_002;
pub(crate) const VK_COLOR_SPACE_HDR10_ST2084_EXT: i32 = 1_000_104_008;

pub(crate) const VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR: u32 = 0x0000_0001;
pub(crate) const VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR: u32 = 0x0000_0001;
pub(crate) const VK_COMPOSITE_ALPHA_PRE_MULTIPLIED_BIT_KHR: u32 = 0x0000_0002;
pub(crate) const VK_COMPOSITE_ALPHA_POST_MULTIPLIED_BIT_KHR: u32 = 0x0000_0004;
pub(crate) const VK_COMPOSITE_ALPHA_INHERIT_BIT_KHR: u32 = 0x0000_0008;

pub(crate) const VK_QUEUE_GRAPHICS_BIT: u32 = 1 << 0;
pub(crate) const VK_QUEUE_COMPUTE_BIT: u32 = 1 << 1;
pub(crate) const VK_QUEUE_TRANSFER_BIT: u32 = 1 << 2;

pub(crate) const VK_PHYSICAL_DEVICE_TYPE_OTHER: i32 = 0;
pub(crate) const VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU: i32 = 1;
pub(crate) const VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU: i32 = 2;
pub(crate) const VK_PHYSICAL_DEVICE_TYPE_VIRTUAL_GPU: i32 = 3;
pub(crate) const VK_PHYSICAL_DEVICE_TYPE_CPU: i32 = 4;

pub(crate) const VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT: u32 = 1 << 0;
pub(crate) const VK_MEMORY_HEAP_DEVICE_LOCAL_BIT: u32 = 1 << 0;
pub(crate) const VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT: u32 = 1 << 1;
pub(crate) const VK_MEMORY_PROPERTY_HOST_COHERENT_BIT: u32 = 1 << 2;
pub(crate) const VK_MEMORY_PROPERTY_HOST_CACHED_BIT: u32 = 1 << 3;
pub(crate) const VK_MEMORY_PROPERTY_LAZILY_ALLOCATED_BIT: u32 = 1 << 4;

pub(crate) const VK_IMAGE_TYPE_1D: i32 = 0;
pub(crate) const VK_IMAGE_TYPE_2D: i32 = 1;
pub(crate) const VK_IMAGE_TYPE_3D: i32 = 2;

pub(crate) const VK_IMAGE_VIEW_TYPE_1D: i32 = 0;
pub(crate) const VK_IMAGE_VIEW_TYPE_2D: i32 = 1;
pub(crate) const VK_IMAGE_VIEW_TYPE_3D: i32 = 2;
pub(crate) const VK_IMAGE_VIEW_TYPE_CUBE: i32 = 3;
pub(crate) const VK_IMAGE_VIEW_TYPE_1D_ARRAY: i32 = 4;
pub(crate) const VK_IMAGE_VIEW_TYPE_2D_ARRAY: i32 = 5;
pub(crate) const VK_IMAGE_VIEW_TYPE_CUBE_ARRAY: i32 = 6;

pub(crate) const VK_IMAGE_TILING_OPTIMAL: i32 = 0;
pub(crate) const VK_IMAGE_CREATE_MUTABLE_FORMAT_BIT: u32 = 0x8;
pub(crate) const VK_IMAGE_CREATE_CUBE_COMPATIBLE_BIT: u32 = 0x10;
pub(crate) const VK_IMAGE_LAYOUT_UNDEFINED: i32 = 0;
pub(crate) const VK_IMAGE_LAYOUT_GENERAL: i32 = 1;
pub(crate) const VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL: i32 = 2;
pub(crate) const VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL: i32 = 3;
pub(crate) const VK_IMAGE_LAYOUT_DEPTH_STENCIL_READ_ONLY_OPTIMAL: i32 = 4;
pub(crate) const VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL: i32 = 5;
pub(crate) const VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL: i32 = 6;
pub(crate) const VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL: i32 = 7;
pub(crate) const VK_IMAGE_LAYOUT_PRESENT_SRC_KHR: i32 = 1_000_001_002;

pub(crate) const VK_IMAGE_USAGE_TRANSFER_SRC_BIT: u32 = 1 << 0;
pub(crate) const VK_IMAGE_USAGE_TRANSFER_DST_BIT: u32 = 1 << 1;
pub(crate) const VK_IMAGE_USAGE_SAMPLED_BIT: u32 = 1 << 2;
pub(crate) const VK_IMAGE_USAGE_STORAGE_BIT: u32 = 1 << 3;
pub(crate) const VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT: u32 = 1 << 4;
pub(crate) const VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT: u32 = 1 << 5;
pub(crate) const VK_IMAGE_USAGE_TRANSIENT_ATTACHMENT_BIT: u32 = 1 << 6;
pub(crate) const VK_IMAGE_USAGE_INPUT_ATTACHMENT_BIT: u32 = 1 << 7;

pub(crate) const VK_IMAGE_ASPECT_COLOR_BIT: u32 = 1 << 0;
pub(crate) const VK_IMAGE_ASPECT_DEPTH_BIT: u32 = 1 << 1;
pub(crate) const VK_IMAGE_ASPECT_STENCIL_BIT: u32 = 1 << 2;

pub(crate) const VK_FORMAT_R8_UNORM: i32 = 9;
pub(crate) const VK_FORMAT_R8G8B8A8_UNORM: i32 = 37;
pub(crate) const VK_FORMAT_R8G8B8A8_SRGB: i32 = 43;
pub(crate) const VK_FORMAT_B8G8R8A8_UNORM: i32 = 44;
pub(crate) const VK_FORMAT_B8G8R8A8_SRGB: i32 = 50;
pub(crate) const VK_FORMAT_R16_SFLOAT: i32 = 76;
pub(crate) const VK_FORMAT_R16G16_SFLOAT: i32 = 83;
pub(crate) const VK_FORMAT_R16G16B16A16_SFLOAT: i32 = 97;
pub(crate) const VK_FORMAT_R32_UINT: i32 = 98;
pub(crate) const VK_FORMAT_R32_SFLOAT: i32 = 100;
pub(crate) const VK_FORMAT_R32G32_SFLOAT: i32 = 103;
pub(crate) const VK_FORMAT_R32G32B32A32_SFLOAT: i32 = 109;
pub(crate) const VK_FORMAT_D32_SFLOAT: i32 = 126;
pub(crate) const VK_FORMAT_D24_UNORM_S8_UINT: i32 = 129;

pub(crate) const VK_FILTER_NEAREST: i32 = 0;
pub(crate) const VK_FILTER_LINEAR: i32 = 1;
pub(crate) const VK_SAMPLER_MIPMAP_MODE_NEAREST: i32 = 0;
pub(crate) const VK_SAMPLER_MIPMAP_MODE_LINEAR: i32 = 1;
pub(crate) const VK_SAMPLER_ADDRESS_MODE_REPEAT: i32 = 0;
pub(crate) const VK_SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT: i32 = 1;
pub(crate) const VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE: i32 = 2;
pub(crate) const VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER: i32 = 3;
pub(crate) const VK_BORDER_COLOR_FLOAT_TRANSPARENT_BLACK: i32 = 0;
pub(crate) const VK_BORDER_COLOR_FLOAT_OPAQUE_BLACK: i32 = 2;
pub(crate) const VK_BORDER_COLOR_FLOAT_OPAQUE_WHITE: i32 = 4;
pub(crate) const VK_COMPARE_OP_NEVER: i32 = 0;
pub(crate) const VK_COMPARE_OP_LESS: i32 = 1;
pub(crate) const VK_COMPARE_OP_EQUAL: i32 = 2;
pub(crate) const VK_COMPARE_OP_LESS_OR_EQUAL: i32 = 3;
pub(crate) const VK_COMPARE_OP_GREATER: i32 = 4;
pub(crate) const VK_COMPARE_OP_NOT_EQUAL: i32 = 5;
pub(crate) const VK_COMPARE_OP_GREATER_OR_EQUAL: i32 = 6;
pub(crate) const VK_COMPARE_OP_ALWAYS: i32 = 7;
pub(crate) const VK_COMPONENT_SWIZZLE_IDENTITY: i32 = 0;

pub(crate) const VK_COMMAND_LEVEL_PRIMARY: i32 = 0;
pub(crate) const VK_SUBPASS_EXTERNAL: u32 = u32::MAX;
pub(crate) const VK_PIPELINE_BIND_POINT_GRAPHICS: i32 = 0;
pub(crate) const VK_SUBPASS_CONTENTS_INLINE: i32 = 0;
pub(crate) const VK_ATTACHMENT_LOAD_OP_LOAD: i32 = 0;
pub(crate) const VK_ATTACHMENT_LOAD_OP_CLEAR: i32 = 1;
pub(crate) const VK_ATTACHMENT_LOAD_OP_DONT_CARE: i32 = 2;
pub(crate) const VK_ATTACHMENT_STORE_OP_STORE: i32 = 0;
pub(crate) const VK_ATTACHMENT_STORE_OP_DONT_CARE: i32 = 1;
pub(crate) const VK_ATTACHMENT_UNUSED: u32 = u32::MAX;
pub(crate) const VK_DEPENDENCY_BY_REGION_BIT: u32 = 1;
pub(crate) const VK_RESOLVE_MODE_NONE: u32 = 0;
pub(crate) const VK_RESOLVE_MODE_SAMPLE_ZERO_BIT: u32 = 1;
pub(crate) const VK_RESOLVE_MODE_AVERAGE_BIT: u32 = 2;
pub(crate) const VK_RESOLVE_MODE_MIN_BIT: u32 = 4;
pub(crate) const VK_RESOLVE_MODE_MAX_BIT: u32 = 8;
pub(crate) const VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT: u32 = 0x0000_0001;
pub(crate) const VK_PIPELINE_STAGE_DRAW_INDIRECT_BIT: u32 = 0x0000_0002;
pub(crate) const VK_PIPELINE_STAGE_VERTEX_INPUT_BIT: u32 = 0x0000_0004;
pub(crate) const VK_PIPELINE_STAGE_VERTEX_SHADER_BIT: u32 = 0x0000_0008;
pub(crate) const VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT: u32 = 0x0000_0080;
pub(crate) const VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT: u32 = 0x0000_0100;
pub(crate) const VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT: u32 = 0x0000_0200;
pub(crate) const VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT: u32 = 0x0000_0400;
pub(crate) const VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT: u32 = 0x0000_0800;
pub(crate) const VK_PIPELINE_STAGE_TRANSFER_BIT: u32 = 0x0000_1000;
pub(crate) const VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT: u32 = 0x0000_2000;
pub(crate) const VK_PIPELINE_STAGE_ALL_COMMANDS_BIT: u32 = 0x0001_0000;

pub(crate) const VK_ACCESS_INDIRECT_COMMAND_READ_BIT: u32 = 0x0000_0001;
pub(crate) const VK_ACCESS_INDEX_READ_BIT: u32 = 0x0000_0002;
pub(crate) const VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT: u32 = 0x0000_0004;
pub(crate) const VK_ACCESS_UNIFORM_READ_BIT: u32 = 0x0000_0008;
pub(crate) const VK_ACCESS_INPUT_ATTACHMENT_READ_BIT: u32 = 0x0000_0010;
pub(crate) const VK_ACCESS_SHADER_READ_BIT: u32 = 0x0000_0020;
pub(crate) const VK_ACCESS_SHADER_WRITE_BIT: u32 = 0x0000_0040;
pub(crate) const VK_ACCESS_COLOR_ATTACHMENT_READ_BIT: u32 = 0x0000_0080;
pub(crate) const VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT: u32 = 0x0000_0100;
pub(crate) const VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT: u32 = 0x0000_0200;
pub(crate) const VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT: u32 = 0x0000_0400;
pub(crate) const VK_ACCESS_TRANSFER_READ_BIT: u32 = 0x0000_0800;
pub(crate) const VK_ACCESS_TRANSFER_WRITE_BIT: u32 = 0x0000_1000;

pub(crate) const VK_QUEUE_FAMILY_IGNORED: u32 = 0xFFFF_FFFF;
pub(crate) const VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT: u32 = 1;
pub(crate) const VK_FENCE_CREATE_SIGNALED_BIT: u32 = 1;
pub(crate) const VK_SEMAPHORE_TYPE_BINARY: i32 = 0;
pub(crate) const VK_SEMAPHORE_TYPE_TIMELINE: i32 = 1;

pub(crate) type PFN_vkEnumerateInstanceExtensionProperties =
    unsafe extern "system" fn(*const c_char, *mut u32, *mut VkExtensionProperties) -> VkResult;
pub(crate) type PFN_vkEnumerateInstanceLayerProperties =
    unsafe extern "system" fn(*mut u32, *mut VkLayerProperties) -> VkResult;
pub(crate) type PFN_vkEnumerateDeviceExtensionProperties = unsafe extern "system" fn(
    VkPhysicalDevice,
    *const c_char,
    *mut u32,
    *mut VkExtensionProperties,
) -> VkResult;
pub(crate) type PFN_vkDestroySurfaceKHR =
    unsafe extern "system" fn(VkInstance, VkSurfaceKHR, *const c_void);
pub(crate) type PFN_vkGetPhysicalDeviceFormatProperties =
    unsafe extern "system" fn(VkPhysicalDevice, i32, *mut VkFormatProperties);
pub(crate) type PFN_vkGetPhysicalDeviceImageFormatProperties =
    unsafe extern "system" fn(
        VkPhysicalDevice,
        i32,
        i32,
        i32,
        u32,
        u32,
        *mut VkImageFormatProperties,
    ) -> VkResult;
pub(crate) type PFN_vkGetPhysicalDeviceSurfaceSupportKHR =
    unsafe extern "system" fn(VkPhysicalDevice, u32, VkSurfaceKHR, *mut u32) -> VkResult;
pub(crate) type PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR =
    unsafe extern "system" fn(
        VkPhysicalDevice,
        VkSurfaceKHR,
        *mut VkSurfaceCapabilitiesKHR,
    ) -> VkResult;
pub(crate) type PFN_vkGetPhysicalDeviceSurfaceFormatsKHR = unsafe extern "system" fn(
    VkPhysicalDevice,
    VkSurfaceKHR,
    *mut u32,
    *mut VkSurfaceFormatKHR,
) -> VkResult;
pub(crate) type PFN_vkGetPhysicalDeviceSurfacePresentModesKHR =
    unsafe extern "system" fn(VkPhysicalDevice, VkSurfaceKHR, *mut u32, *mut i32) -> VkResult;
#[cfg(windows)]
pub(crate) type PFN_vkCreateWin32SurfaceKHR = unsafe extern "system" fn(
    VkInstance,
    *const VkWin32SurfaceCreateInfoKHR,
    *const c_void,
    *mut VkSurfaceKHR,
) -> VkResult;
#[cfg(target_os = "android")]
pub(crate) type PFN_vkCreateAndroidSurfaceKHR = unsafe extern "system" fn(
    VkInstance,
    *const VkAndroidSurfaceCreateInfoKHR,
    *const c_void,
    *mut VkSurfaceKHR,
) -> VkResult;
pub(crate) type PFN_vkCreateSwapchainKHR = unsafe extern "system" fn(
    VkDevice,
    *const VkSwapchainCreateInfoKHR,
    *const c_void,
    *mut VkSwapchainKHR,
) -> VkResult;
pub(crate) type PFN_vkDestroySwapchainKHR =
    unsafe extern "system" fn(VkDevice, VkSwapchainKHR, *const c_void);
pub(crate) type PFN_vkGetSwapchainImagesKHR =
    unsafe extern "system" fn(VkDevice, VkSwapchainKHR, *mut u32, *mut VkImage) -> VkResult;
pub(crate) type PFN_vkAcquireNextImageKHR = unsafe extern "system" fn(
    VkDevice,
    VkSwapchainKHR,
    u64,
    VkSemaphore,
    VkFence,
    *mut u32,
) -> VkResult;
pub(crate) type PFN_vkQueuePresentKHR =
    unsafe extern "system" fn(VkQueue, *const VkPresentInfoKHR) -> VkResult;
pub(crate) type PFN_vkWaitForPresentKHR =
    unsafe extern "system" fn(VkDevice, VkSwapchainKHR, u64, u64) -> VkResult;
pub(crate) type PFN_vkQueueWaitIdle = unsafe extern "system" fn(VkQueue) -> VkResult;
pub(crate) type PFN_vkCreateShaderModule = unsafe extern "system" fn(
    VkDevice,
    *const VkShaderModuleCreateInfo,
    *const c_void,
    *mut VkShaderModule,
) -> VkResult;
pub(crate) type PFN_vkDestroyShaderModule =
    unsafe extern "system" fn(VkDevice, VkShaderModule, *const c_void);
pub(crate) type PFN_vkCreateDescriptorSetLayout = unsafe extern "system" fn(
    VkDevice,
    *const VkDescriptorSetLayoutCreateInfo,
    *const c_void,
    *mut VkDescriptorSetLayout,
) -> VkResult;
pub(crate) type PFN_vkDestroyDescriptorSetLayout =
    unsafe extern "system" fn(VkDevice, VkDescriptorSetLayout, *const c_void);
pub(crate) type PFN_vkCreatePipelineLayout = unsafe extern "system" fn(
    VkDevice,
    *const VkPipelineLayoutCreateInfo,
    *const c_void,
    *mut VkPipelineLayout,
) -> VkResult;
pub(crate) type PFN_vkDestroyPipelineLayout =
    unsafe extern "system" fn(VkDevice, VkPipelineLayout, *const c_void);
pub(crate) type PFN_vkCreateDescriptorPool = unsafe extern "system" fn(
    VkDevice,
    *const VkDescriptorPoolCreateInfo,
    *const c_void,
    *mut VkDescriptorPool,
) -> VkResult;
pub(crate) type PFN_vkDestroyDescriptorPool =
    unsafe extern "system" fn(VkDevice, VkDescriptorPool, *const c_void);
pub(crate) type PFN_vkAllocateDescriptorSets = unsafe extern "system" fn(
    VkDevice,
    *const VkDescriptorSetAllocateInfo,
    *mut VkDescriptorSet,
) -> VkResult;
pub(crate) type PFN_vkUpdateDescriptorSets =
    unsafe extern "system" fn(VkDevice, u32, *const VkWriteDescriptorSet, u32, *const c_void);
pub(crate) type PFN_vkCreateGraphicsPipelines = unsafe extern "system" fn(
    VkDevice,
    VkPipelineCache,
    u32,
    *const VkGraphicsPipelineCreateInfo,
    *const c_void,
    *mut VkPipeline,
) -> VkResult;
pub(crate) type PFN_vkCreateComputePipelines = unsafe extern "system" fn(
    VkDevice,
    VkPipelineCache,
    u32,
    *const VkComputePipelineCreateInfo,
    *const c_void,
    *mut VkPipeline,
) -> VkResult;
pub(crate) type PFN_vkDestroyPipeline =
    unsafe extern "system" fn(VkDevice, VkPipeline, *const c_void);
pub(crate) type PFN_vkCmdBindPipeline = unsafe extern "system" fn(VkCommandBuffer, i32, VkPipeline);
pub(crate) type PFN_vkCmdBindDescriptorSets = unsafe extern "system" fn(
    VkCommandBuffer,
    i32,
    VkPipelineLayout,
    u32,
    u32,
    *const VkDescriptorSet,
    u32,
    *const u32,
);
pub(crate) type PFN_vkCmdPushConstants =
    unsafe extern "system" fn(VkCommandBuffer, VkPipelineLayout, u32, u32, u32, *const c_void);
pub(crate) type PFN_vkCmdBindVertexBuffers =
    unsafe extern "system" fn(VkCommandBuffer, u32, u32, *const VkBuffer, *const u64);
pub(crate) type PFN_vkCmdBindIndexBuffer =
    unsafe extern "system" fn(VkCommandBuffer, VkBuffer, u64, i32);
pub(crate) type PFN_vkCmdSetViewport =
    unsafe extern "system" fn(VkCommandBuffer, u32, u32, *const VkViewport);
pub(crate) type PFN_vkCmdSetScissor =
    unsafe extern "system" fn(VkCommandBuffer, u32, u32, *const VkRect2D);
pub(crate) type PFN_vkCmdDraw = unsafe extern "system" fn(VkCommandBuffer, u32, u32, u32, u32);
pub(crate) type PFN_vkCmdDrawIndexed =
    unsafe extern "system" fn(VkCommandBuffer, u32, u32, u32, i32, u32);
pub(crate) type PFN_vkCmdDrawIndirect =
    unsafe extern "system" fn(VkCommandBuffer, VkBuffer, u64, u32, u32);
pub(crate) type PFN_vkCmdDrawIndexedIndirect =
    unsafe extern "system" fn(VkCommandBuffer, VkBuffer, u64, u32, u32);
pub(crate) type PFN_vkCmdDispatch = unsafe extern "system" fn(VkCommandBuffer, u32, u32, u32);
pub(crate) type PFN_vkCmdDispatchIndirect =
    unsafe extern "system" fn(VkCommandBuffer, VkBuffer, u64);
pub(crate) type PFN_vkGetInstanceProcAddr =
    unsafe extern "system" fn(VkInstance, *const c_char) -> *const c_void;
pub(crate) type PFN_vkGetDeviceProcAddr =
    unsafe extern "system" fn(VkDevice, *const c_char) -> *const c_void;
pub(crate) type PFN_vkEnumerateInstanceVersion = unsafe extern "system" fn(*mut u32) -> VkResult;
pub(crate) type PFN_vkCreateInstance = unsafe extern "system" fn(
    *const VkInstanceCreateInfo,
    *const c_void,
    *mut VkInstance,
) -> VkResult;
pub(crate) type PFN_vkDestroyInstance = unsafe extern "system" fn(VkInstance, *const c_void);
pub(crate) type PFN_vkEnumeratePhysicalDevices =
    unsafe extern "system" fn(VkInstance, *mut u32, *mut VkPhysicalDevice) -> VkResult;
pub(crate) type PFN_vkGetPhysicalDeviceProperties =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceProperties);
pub(crate) type PFN_vkGetPhysicalDeviceFeatures =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceFeatures);
pub(crate) type PFN_vkGetPhysicalDeviceFeatures2 =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceFeatures2);
pub(crate) type PFN_vkGetPhysicalDeviceQueueFamilyProperties =
    unsafe extern "system" fn(VkPhysicalDevice, *mut u32, *mut VkQueueFamilyProperties);
pub(crate) type PFN_vkGetPhysicalDeviceMemoryProperties =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceMemoryProperties);
pub(crate) type PFN_vkGetPhysicalDeviceMemoryProperties2 =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceMemoryProperties2);
pub(crate) type PFN_vkGetPhysicalDeviceProperties2 =
    unsafe extern "system" fn(VkPhysicalDevice, *mut VkPhysicalDeviceProperties2);
pub(crate) type PFN_vkCreateDevice = unsafe extern "system" fn(
    VkPhysicalDevice,
    *const VkDeviceCreateInfo,
    *const c_void,
    *mut VkDevice,
) -> VkResult;
pub(crate) type PFN_vkDestroyDevice = unsafe extern "system" fn(VkDevice, *const c_void);
pub(crate) type PFN_vkGetDeviceQueue = unsafe extern "system" fn(VkDevice, u32, u32, *mut VkQueue);
pub(crate) type PFN_vkCreateBuffer = unsafe extern "system" fn(
    VkDevice,
    *const VkBufferCreateInfo,
    *const c_void,
    *mut VkBuffer,
) -> VkResult;
pub(crate) type PFN_vkDestroyBuffer = unsafe extern "system" fn(VkDevice, VkBuffer, *const c_void);
pub(crate) type PFN_vkGetBufferMemoryRequirements =
    unsafe extern "system" fn(VkDevice, VkBuffer, *mut VkMemoryRequirements);
pub(crate) type PFN_vkAllocateMemory = unsafe extern "system" fn(
    VkDevice,
    *const VkMemoryAllocateInfo,
    *const c_void,
    *mut VkDeviceMemory,
) -> VkResult;
pub(crate) type PFN_vkFreeMemory =
    unsafe extern "system" fn(VkDevice, VkDeviceMemory, *const c_void);
pub(crate) type PFN_vkMapMemory = unsafe extern "system" fn(
    VkDevice,
    VkDeviceMemory,
    u64,
    u64,
    u32,
    *mut *mut c_void,
) -> VkResult;
pub(crate) type PFN_vkUnmapMemory = unsafe extern "system" fn(VkDevice, VkDeviceMemory);
pub(crate) type PFN_vkFlushMappedMemoryRanges =
    unsafe extern "system" fn(VkDevice, u32, *const VkMappedMemoryRange) -> VkResult;
pub(crate) type PFN_vkInvalidateMappedMemoryRanges =
    unsafe extern "system" fn(VkDevice, u32, *const VkMappedMemoryRange) -> VkResult;
pub(crate) type PFN_vkBindBufferMemory =
    unsafe extern "system" fn(VkDevice, VkBuffer, VkDeviceMemory, u64) -> VkResult;
pub(crate) type PFN_vkCreateImage = unsafe extern "system" fn(
    VkDevice,
    *const VkImageCreateInfo,
    *const c_void,
    *mut VkImage,
) -> VkResult;
pub(crate) type PFN_vkDestroyImage = unsafe extern "system" fn(VkDevice, VkImage, *const c_void);
pub(crate) type PFN_vkGetImageMemoryRequirements =
    unsafe extern "system" fn(VkDevice, VkImage, *mut VkMemoryRequirements);
pub(crate) type PFN_vkBindImageMemory =
    unsafe extern "system" fn(VkDevice, VkImage, VkDeviceMemory, u64) -> VkResult;
pub(crate) type PFN_vkCreateImageView = unsafe extern "system" fn(
    VkDevice,
    *const VkImageViewCreateInfo,
    *const c_void,
    *mut VkImageView,
) -> VkResult;
pub(crate) type PFN_vkDestroyImageView =
    unsafe extern "system" fn(VkDevice, VkImageView, *const c_void);
pub(crate) type PFN_vkCreateSampler = unsafe extern "system" fn(
    VkDevice,
    *const VkSamplerCreateInfo,
    *const c_void,
    *mut VkSampler,
) -> VkResult;
pub(crate) type PFN_vkDestroySampler =
    unsafe extern "system" fn(VkDevice, VkSampler, *const c_void);
pub(crate) type PFN_vkCreateCommandPool = unsafe extern "system" fn(
    VkDevice,
    *const VkCommandPoolCreateInfo,
    *const c_void,
    *mut VkCommandPool,
) -> VkResult;
pub(crate) type PFN_vkDestroyCommandPool =
    unsafe extern "system" fn(VkDevice, VkCommandPool, *const c_void);
pub(crate) type PFN_vkResetCommandPool =
    unsafe extern "system" fn(VkDevice, VkCommandPool, u32) -> VkResult;
pub(crate) type PFN_vkAllocateCommandBuffers = unsafe extern "system" fn(
    VkDevice,
    *const VkCommandBufferAllocateInfo,
    *mut VkCommandBuffer,
) -> VkResult;
pub(crate) type PFN_vkFreeCommandBuffers =
    unsafe extern "system" fn(VkDevice, VkCommandPool, u32, *const VkCommandBuffer);
pub(crate) type PFN_vkBeginCommandBuffer =
    unsafe extern "system" fn(VkCommandBuffer, *const VkCommandBufferBeginInfo) -> VkResult;
pub(crate) type PFN_vkEndCommandBuffer = unsafe extern "system" fn(VkCommandBuffer) -> VkResult;
pub(crate) type PFN_vkCreateFence = unsafe extern "system" fn(
    VkDevice,
    *const VkFenceCreateInfo,
    *const c_void,
    *mut VkFence,
) -> VkResult;
pub(crate) type PFN_vkDestroyFence = unsafe extern "system" fn(VkDevice, VkFence, *const c_void);
pub(crate) type PFN_vkResetFences =
    unsafe extern "system" fn(VkDevice, u32, *const VkFence) -> VkResult;
pub(crate) type PFN_vkWaitForFences =
    unsafe extern "system" fn(VkDevice, u32, *const VkFence, u32, u64) -> VkResult;
pub(crate) type PFN_vkGetFenceStatus = unsafe extern "system" fn(VkDevice, VkFence) -> VkResult;
pub(crate) type PFN_vkCreateSemaphore = unsafe extern "system" fn(
    VkDevice,
    *const VkSemaphoreCreateInfo,
    *const c_void,
    *mut VkSemaphore,
) -> VkResult;
pub(crate) type PFN_vkDestroySemaphore =
    unsafe extern "system" fn(VkDevice, VkSemaphore, *const c_void);
pub(crate) type PFN_vkGetSemaphoreCounterValue =
    unsafe extern "system" fn(VkDevice, VkSemaphore, *mut u64) -> VkResult;
pub(crate) type PFN_vkWaitSemaphores =
    unsafe extern "system" fn(VkDevice, *const VkSemaphoreWaitInfo, u64) -> VkResult;
pub(crate) type PFN_vkSignalSemaphore =
    unsafe extern "system" fn(VkDevice, *const c_void) -> VkResult;
pub(crate) type PFN_vkDeviceWaitIdle = unsafe extern "system" fn(VkDevice) -> VkResult;
pub(crate) type PFN_vkCreatePipelineCache = unsafe extern "system" fn(
    VkDevice,
    *const VkPipelineCacheCreateInfo,
    *const c_void,
    *mut VkPipelineCache,
) -> VkResult;
pub(crate) type PFN_vkDestroyPipelineCache =
    unsafe extern "system" fn(VkDevice, VkPipelineCache, *const c_void);
pub(crate) type PFN_vkGetPipelineCacheData =
    unsafe extern "system" fn(VkDevice, VkPipelineCache, *mut usize, *mut c_void) -> VkResult;
pub(crate) type PFN_vkMergePipelineCaches =
    unsafe extern "system" fn(VkDevice, VkPipelineCache, u32, *const VkPipelineCache) -> VkResult;
pub(crate) type PFN_vkCreateQueryPool = unsafe extern "system" fn(
    VkDevice,
    *const VkQueryPoolCreateInfo,
    *const c_void,
    *mut VkQueryPool,
) -> VkResult;
pub(crate) type PFN_vkDestroyQueryPool =
    unsafe extern "system" fn(VkDevice, VkQueryPool, *const c_void);
pub(crate) type PFN_vkResetQueryPool = unsafe extern "system" fn(VkDevice, VkQueryPool, u32, u32);
pub(crate) type PFN_vkGetQueryPoolResults = unsafe extern "system" fn(
    VkDevice,
    VkQueryPool,
    u32,
    u32,
    usize,
    *mut c_void,
    u64,
    u32,
) -> VkResult;
pub(crate) type PFN_vkCmdWriteTimestamp =
    unsafe extern "system" fn(VkCommandBuffer, u32, VkQueryPool, u32);
pub(crate) type PFN_vkCmdBeginQuery =
    unsafe extern "system" fn(VkCommandBuffer, VkQueryPool, u32, u32);
pub(crate) type PFN_vkCmdEndQuery = unsafe extern "system" fn(VkCommandBuffer, VkQueryPool, u32);
pub(crate) type PFN_vkCmdBeginDebugUtilsLabelEXT =
    unsafe extern "system" fn(VkCommandBuffer, *const VkDebugUtilsLabelEXT);
pub(crate) type PFN_vkCmdInsertDebugUtilsLabelEXT =
    unsafe extern "system" fn(VkCommandBuffer, *const VkDebugUtilsLabelEXT);
pub(crate) type PFN_vkCmdEndDebugUtilsLabelEXT = unsafe extern "system" fn(VkCommandBuffer);
pub(crate) type PFN_vkDebugUtilsMessengerCallbackEXT = unsafe extern "system" fn(
    u32,
    u32,
    *const VkDebugUtilsMessengerCallbackDataEXT,
    *mut c_void,
) -> u32;
pub(crate) type PFN_vkCreateDebugUtilsMessengerEXT = unsafe extern "system" fn(
    VkInstance,
    *const VkDebugUtilsMessengerCreateInfoEXT,
    *const c_void,
    *mut VkDebugUtilsMessengerEXT,
) -> VkResult;
pub(crate) type PFN_vkDestroyDebugUtilsMessengerEXT =
    unsafe extern "system" fn(VkInstance, VkDebugUtilsMessengerEXT, *const c_void);
pub(crate) type PFN_vkCreateRenderPass = unsafe extern "system" fn(
    VkDevice,
    *const VkRenderPassCreateInfo,
    *const c_void,
    *mut VkRenderPass,
) -> VkResult;
pub(crate) type PFN_vkCreateRenderPass2 = unsafe extern "system" fn(
    VkDevice,
    *const VkRenderPassCreateInfo2,
    *const c_void,
    *mut VkRenderPass,
) -> VkResult;
pub(crate) type PFN_vkDestroyRenderPass =
    unsafe extern "system" fn(VkDevice, VkRenderPass, *const c_void);
pub(crate) type PFN_vkCreateFramebuffer = unsafe extern "system" fn(
    VkDevice,
    *const VkFramebufferCreateInfo,
    *const c_void,
    *mut VkFramebuffer,
) -> VkResult;
pub(crate) type PFN_vkDestroyFramebuffer =
    unsafe extern "system" fn(VkDevice, VkFramebuffer, *const c_void);
pub(crate) type PFN_vkCmdBeginRenderPass =
    unsafe extern "system" fn(VkCommandBuffer, *const VkRenderPassBeginInfo, i32);
pub(crate) type PFN_vkCmdEndRenderPass = unsafe extern "system" fn(VkCommandBuffer);
pub(crate) type PFN_vkCmdNextSubpass = unsafe extern "system" fn(VkCommandBuffer, i32);
pub(crate) type PFN_vkCmdCopyBuffer =
    unsafe extern "system" fn(VkCommandBuffer, VkBuffer, VkBuffer, u32, *const VkBufferCopy);
pub(crate) type PFN_vkCmdFillBuffer =
    unsafe extern "system" fn(VkCommandBuffer, VkBuffer, u64, u64, u32);
pub(crate) type PFN_vkCmdCopyBufferToImage = unsafe extern "system" fn(
    VkCommandBuffer,
    VkBuffer,
    VkImage,
    i32,
    u32,
    *const VkBufferImageCopy,
);
pub(crate) type PFN_vkCmdCopyImageToBuffer = unsafe extern "system" fn(
    VkCommandBuffer,
    VkImage,
    i32,
    VkBuffer,
    u32,
    *const VkBufferImageCopy,
);
pub(crate) type PFN_vkCmdCopyImage =
    unsafe extern "system" fn(VkCommandBuffer, VkImage, i32, VkImage, i32, u32, *const VkImageCopy);
pub(crate) type PFN_vkCmdResolveImage = unsafe extern "system" fn(
    VkCommandBuffer,
    VkImage,
    i32,
    VkImage,
    i32,
    u32,
    *const VkImageResolve,
);
pub(crate) type PFN_vkCmdClearColorImage = unsafe extern "system" fn(
    VkCommandBuffer,
    VkImage,
    i32,
    *const VkClearColorValue,
    u32,
    *const VkImageSubresourceRange,
);
pub(crate) type PFN_vkCmdClearDepthStencilImage = unsafe extern "system" fn(
    VkCommandBuffer,
    VkImage,
    i32,
    *const VkClearDepthStencilValue,
    u32,
    *const VkImageSubresourceRange,
);
pub(crate) type PFN_vkCmdPipelineBarrier = unsafe extern "system" fn(
    VkCommandBuffer,
    u32,
    u32,
    u32,
    u32,
    *const VkMemoryBarrier,
    u32,
    *const VkBufferMemoryBarrier,
    u32,
    *const VkImageMemoryBarrier,
);
pub(crate) type PFN_vkQueueSubmit =
    unsafe extern "system" fn(VkQueue, u32, *const VkSubmitInfo, VkFence) -> VkResult;

#[repr(C)]
pub(crate) struct VkApplicationInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub p_application_name: *const c_char,
    pub application_version: u32,
    pub p_engine_name: *const c_char,
    pub engine_version: u32,
    pub api_version: u32,
}

#[repr(C)]
pub(crate) struct VkInstanceCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub p_application_info: *const VkApplicationInfo,
    pub enabled_layer_count: u32,
    pub pp_enabled_layer_names: *const *const c_char,
    pub enabled_extension_count: u32,
    pub pp_enabled_extension_names: *const *const c_char,
}

#[repr(C)]
pub(crate) struct VkDeviceQueueCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub queue_family_index: u32,
    pub queue_count: u32,
    pub p_queue_priorities: *const f32,
}

#[repr(C)]
pub(crate) struct VkDeviceCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub queue_create_info_count: u32,
    pub p_queue_create_infos: *const VkDeviceQueueCreateInfo,
    pub enabled_layer_count: u32,
    pub pp_enabled_layer_names: *const *const c_char,
    pub enabled_extension_count: u32,
    pub pp_enabled_extension_names: *const *const c_char,
    pub p_enabled_features: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_snake_case, dead_code)]
pub(crate) struct VkPhysicalDeviceLimits {
    pub maxImageDimension1D: u32,
    pub maxImageDimension2D: u32,
    pub maxImageDimension3D: u32,
    pub maxImageDimensionCube: u32,
    pub maxImageArrayLayers: u32,
    pub maxTexelBufferElements: u32,
    pub maxUniformBufferRange: u32,
    pub maxStorageBufferRange: u32,
    pub maxPushConstantsSize: u32,
    pub maxMemoryAllocationCount: u32,
    pub maxSamplerAllocationCount: u32,
    pub bufferImageGranularity: u64,
    pub sparseAddressSpaceSize: u64,
    pub maxBoundDescriptorSets: u32,
    pub maxPerStageDescriptorSamplers: u32,
    pub maxPerStageDescriptorUniformBuffers: u32,
    pub maxPerStageDescriptorStorageBuffers: u32,
    pub maxPerStageDescriptorSampledImages: u32,
    pub maxPerStageDescriptorStorageImages: u32,
    pub maxPerStageDescriptorInputAttachments: u32,
    pub maxPerStageResources: u32,
    pub maxDescriptorSetSamplers: u32,
    pub maxDescriptorSetUniformBuffers: u32,
    pub maxDescriptorSetUniformBuffersDynamic: u32,
    pub maxDescriptorSetStorageBuffers: u32,
    pub maxDescriptorSetStorageBuffersDynamic: u32,
    pub maxDescriptorSetSampledImages: u32,
    pub maxDescriptorSetStorageImages: u32,
    pub maxDescriptorSetInputAttachments: u32,
    pub maxVertexInputAttributes: u32,
    pub maxVertexInputBindings: u32,
    pub maxVertexInputAttributeOffset: u32,
    pub maxVertexInputBindingStride: u32,
    pub maxVertexOutputComponents: u32,
    pub maxTessellationGenerationLevel: u32,
    pub maxTessellationPatchSize: u32,
    pub maxTessellationControlPerVertexInputComponents: u32,
    pub maxTessellationControlPerVertexOutputComponents: u32,
    pub maxTessellationControlPerPatchOutputComponents: u32,
    pub maxTessellationControlTotalOutputComponents: u32,
    pub maxTessellationEvaluationInputComponents: u32,
    pub maxTessellationEvaluationOutputComponents: u32,
    pub maxGeometryShaderInvocations: u32,
    pub maxGeometryInputComponents: u32,
    pub maxGeometryOutputComponents: u32,
    pub maxGeometryOutputVertices: u32,
    pub maxGeometryTotalOutputComponents: u32,
    pub maxFragmentInputComponents: u32,
    pub maxFragmentOutputAttachments: u32,
    pub maxFragmentDualSrcAttachments: u32,
    pub maxFragmentCombinedOutputResources: u32,
    pub maxComputeSharedMemorySize: u32,
    pub maxComputeWorkGroupCount: [u32; 3],
    pub maxComputeWorkGroupInvocations: u32,
    pub maxComputeWorkGroupSize: [u32; 3],
    pub subPixelPrecisionBits: u32,
    pub subTexelPrecisionBits: u32,
    pub mipmapPrecisionBits: u32,
    pub maxDrawIndexedIndexValue: u32,
    pub maxDrawIndirectCount: u32,
    pub maxSamplerLodBias: f32,
    pub maxSamplerAnisotropy: f32,
    pub maxViewports: u32,
    pub maxViewportDimensions: [u32; 2],
    pub viewportBoundsRange: [f32; 2],
    pub viewportSubPixelBits: u32,
    pub minMemoryMapAlignment: usize,
    pub minTexelBufferOffsetAlignment: u64,
    pub minUniformBufferOffsetAlignment: u64,
    pub minStorageBufferOffsetAlignment: u64,
    pub minTexelOffset: i32,
    pub maxTexelOffset: u32,
    pub minTexelGatherOffset: i32,
    pub maxTexelGatherOffset: u32,
    pub minInterpolationOffset: f32,
    pub maxInterpolationOffset: f32,
    pub subPixelInterpolationOffsetBits: u32,
    pub maxFramebufferWidth: u32,
    pub maxFramebufferHeight: u32,
    pub maxFramebufferLayers: u32,
    pub framebufferColorSampleCounts: u32,
    pub framebufferDepthSampleCounts: u32,
    pub framebufferStencilSampleCounts: u32,
    pub framebufferNoAttachmentsSampleCounts: u32,
    pub maxColorAttachments: u32,
    pub sampledImageColorSampleCounts: u32,
    pub sampledImageIntegerSampleCounts: u32,
    pub sampledImageDepthSampleCounts: u32,
    pub sampledImageStencilSampleCounts: u32,
    pub storageImageSampleCounts: u32,
    pub maxSampleMaskWords: u32,
    pub timestampComputeAndGraphics: u32,
    pub timestampPeriod: f32,
    pub maxClipDistances: u32,
    pub maxCullDistances: u32,
    pub maxCombinedClipAndCullDistances: u32,
    pub discreteQueuePriorities: u32,
    pub pointSizeRange: [f32; 2],
    pub lineWidthRange: [f32; 2],
    pub pointSizeGranularity: f32,
    pub lineWidthGranularity: f32,
    pub strictLines: u32,
    pub standardSampleLocations: u32,
    pub optimalBufferCopyOffsetAlignment: u64,
    pub optimalBufferCopyRowPitchAlignment: u64,
    pub nonCoherentAtomSize: u64,
}

impl Default for VkPhysicalDeviceLimits {
    fn default() -> Self {
        // SAFETY: VkPhysicalDeviceLimits is plain integer/float data.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct VkPhysicalDeviceSparseProperties {
    pub raw: [u32; 5],
}

/// Prefix-compatible physical device properties storage. The Vulkan C
/// structure is smaller than the padded tail; the prefix offsets match the
/// standard 1.0 layout on 64-bit and 32-bit targets.
#[repr(C, align(8))]
pub(crate) struct VkPhysicalDeviceProperties {
    pub api_version: u32,
    pub driver_version: u32,
    pub vendor_id: u32,
    pub device_id: u32,
    pub device_type: i32,
    pub device_name: [u8; 256],
    pub pipeline_cache_uuid: [u8; 16],
    pub limits: VkPhysicalDeviceLimits,
    pub sparse_properties: VkPhysicalDeviceSparseProperties,
}

impl Default for VkPhysicalDeviceProperties {
    fn default() -> Self {
        Self {
            api_version: 0,
            driver_version: 0,
            vendor_id: 0,
            device_id: 0,
            device_type: VK_PHYSICAL_DEVICE_TYPE_OTHER,
            device_name: [0; 256],
            pipeline_cache_uuid: [0; 16],
            limits: VkPhysicalDeviceLimits::default(),
            sparse_properties: VkPhysicalDeviceSparseProperties::default(),
        }
    }
}

impl VkPhysicalDeviceProperties {
    pub(crate) fn device_name(&self) -> String {
        let end = self
            .device_name
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(self.device_name.len());
        String::from_utf8_lossy(&self.device_name[..end]).into_owned()
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkExtent3D {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkFormatProperties {
    pub linear_tiling_features: u32,
    pub optimal_tiling_features: u32,
    pub buffer_features: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkImageFormatProperties {
    pub max_extent: VkExtent3D,
    pub max_mip_levels: u32,
    pub max_array_layers: u32,
    pub sample_counts: u32,
    pub max_resource_size: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkQueueFamilyProperties {
    pub queue_flags: u32,
    pub queue_count: u32,
    pub timestamp_valid_bits: u32,
    pub min_image_transfer_granularity: VkExtent3D,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkMemoryType {
    pub property_flags: u32,
    pub heap_index: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkMemoryHeap {
    pub size: u64,
    pub flags: u32,
    pub _padding: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkPhysicalDeviceMemoryProperties {
    pub memory_type_count: u32,
    pub memory_types: [VkMemoryType; 32],
    pub memory_heap_count: u32,
    pub memory_heaps: [VkMemoryHeap; 16],
}

#[repr(C)]
pub(crate) struct VkPhysicalDeviceMemoryProperties2 {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub memory_properties: VkPhysicalDeviceMemoryProperties,
}

#[repr(C)]
pub(crate) struct VkPhysicalDeviceMemoryBudgetPropertiesEXT {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub heap_budget: [u64; 16],
    pub heap_usage: [u64; 16],
}

#[repr(C)]
pub(crate) struct VkBufferCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub size: u64,
    pub usage: u32,
    pub sharing_mode: i32,
    pub queue_family_index_count: u32,
    pub p_queue_family_indices: *const u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkMemoryRequirements {
    pub size: u64,
    pub alignment: u64,
    pub memory_type_bits: u32,
}

#[repr(C)]
pub(crate) struct VkMemoryAllocateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub allocation_size: u64,
    pub memory_type_index: u32,
}

#[repr(C)]
pub(crate) struct VkPipelineCacheCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub initial_data_size: usize,
    pub p_initial_data: *const c_void,
}

#[repr(C)]
pub(crate) struct VkQueryPoolCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub query_type: i32,
    pub query_count: u32,
    pub pipeline_statistics: u32,
}

#[repr(C)]
pub(crate) struct VkDebugUtilsLabelEXT {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub p_label_name: *const c_char,
    pub color: [f32; 4],
}

#[repr(C)]
pub(crate) struct VkDebugUtilsMessengerCallbackDataEXT {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub p_message_id_name: *const c_char,
    pub message_id_number: i32,
    pub p_message: *const c_char,
    pub queue_label_count: u32,
    pub p_queue_labels: *const c_void,
    pub command_buffer_label_count: u32,
    pub p_command_buffer_labels: *const c_void,
    pub object_count: u32,
    pub p_objects: *const c_void,
}

#[repr(C)]
pub(crate) struct VkDebugUtilsMessengerCreateInfoEXT {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub message_severity: u32,
    pub message_type: u32,
    pub pfn_user_callback: Option<PFN_vkDebugUtilsMessengerCallbackEXT>,
    pub p_user_data: *mut c_void,
}

#[repr(C)]
pub(crate) struct VkMappedMemoryRange {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub memory: VkDeviceMemory,
    pub offset: u64,
    pub size: u64,
}

#[repr(C)]
pub(crate) struct VkImageCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub image_type: i32,
    pub format: i32,
    pub extent: VkExtent3D,
    pub mip_levels: u32,
    pub array_layers: u32,
    pub samples: i32,
    pub tiling: i32,
    pub usage: u32,
    pub sharing_mode: i32,
    pub queue_family_index_count: u32,
    pub p_queue_family_indices: *const u32,
    pub initial_layout: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkComponentMapping {
    pub r: i32,
    pub g: i32,
    pub b: i32,
    pub a: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkImageSubresourceRange {
    pub aspect_mask: u32,
    pub base_mip_level: u32,
    pub level_count: u32,
    pub base_array_layer: u32,
    pub layer_count: u32,
}

#[repr(C)]
pub(crate) struct VkImageViewCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub image: VkImage,
    pub view_type: i32,
    pub format: i32,
    pub components: VkComponentMapping,
    pub subresource_range: VkImageSubresourceRange,
}

#[repr(C)]
pub(crate) struct VkSamplerCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub mag_filter: i32,
    pub min_filter: i32,
    pub mipmap_mode: i32,
    pub address_mode_u: i32,
    pub address_mode_v: i32,
    pub address_mode_w: i32,
    pub mip_lod_bias: f32,
    pub anisotropy_enable: u32,
    pub max_anisotropy: f32,
    pub compare_enable: u32,
    pub compare_op: i32,
    pub min_lod: f32,
    pub max_lod: f32,
    pub border_color: i32,
    pub unnormalized_coordinates: u32,
}

#[repr(C)]
pub(crate) struct VkCommandPoolCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub queue_family_index: u32,
}

#[repr(C)]
pub(crate) struct VkCommandBufferAllocateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub command_pool: VkCommandPool,
    pub level: i32,
    pub command_buffer_count: u32,
}

#[repr(C)]
pub(crate) struct VkCommandBufferBeginInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub inheritance_info: *const c_void,
}

#[repr(C)]
pub(crate) struct VkFenceCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
}

#[repr(C)]
pub(crate) struct VkSemaphoreCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
}

#[repr(C)]
pub(crate) struct VkSubmitInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub wait_semaphore_count: u32,
    pub wait_semaphores: *const VkSemaphore,
    pub wait_dst_stage_mask: *const u32,
    pub command_buffer_count: u32,
    pub command_buffers: *const VkCommandBuffer,
    pub signal_semaphore_count: u32,
    pub signal_semaphores: *const VkSemaphore,
}

#[repr(C)]
pub(crate) struct VkSemaphoreTypeCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub semaphore_type: i32,
    pub initial_value: u64,
}

#[repr(C)]
pub(crate) struct VkTimelineSemaphoreSubmitInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub wait_semaphore_value_count: u32,
    pub wait_semaphore_values: *const u64,
    pub signal_semaphore_value_count: u32,
    pub signal_semaphore_values: *const u64,
}

#[repr(C)]
pub(crate) struct VkSemaphoreWaitInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub semaphore_count: u32,
    pub semaphores: *const VkSemaphore,
    pub values: *const u64,
}

#[repr(C)]
pub(crate) struct VkPhysicalDeviceVulkan11Features {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub storage_buffer_16_bit_access: u32,
    pub uniform_and_storage_buffer_16_bit_access: u32,
    pub storage_push_constant_16: u32,
    pub storage_input_output_16: u32,
    pub multiview: u32,
    pub multiview_geometry_shader: u32,
    pub multiview_tessellation_shader: u32,
    pub variable_pointers_storage_buffer: u32,
    pub variable_pointers: u32,
    pub protected_memory: u32,
    pub sampler_ycbcr_conversion: u32,
    pub shader_draw_parameters: u32,
}

impl Default for VkPhysicalDeviceVulkan11Features {
    fn default() -> Self {
        // SAFETY: all fields are plain integers and pointers; zero is the
        // Vulkan "disabled" representation for the feature chain.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub(crate) struct VkPhysicalDeviceVulkan12Features {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub sampler_mirror_clamp_to_edge: u32,
    pub draw_indirect_count: u32,
    pub storage_buffer_8_bit_access: u32,
    pub uniform_and_storage_buffer_8_bit_access: u32,
    pub storage_push_constant_8: u32,
    pub shader_buffer_int64_atomics: u32,
    pub shader_shared_int64_atomics: u32,
    pub shader_float16: u32,
    pub shader_int8: u32,
    pub descriptor_indexing: u32,
    pub shader_input_attachment_array_dynamic_indexing: u32,
    pub shader_uniform_texel_buffer_array_dynamic_indexing: u32,
    pub shader_storage_texel_buffer_array_dynamic_indexing: u32,
    pub shader_uniform_buffer_array_non_uniform_indexing: u32,
    pub shader_sampled_image_array_non_uniform_indexing: u32,
    pub shader_storage_buffer_array_non_uniform_indexing: u32,
    pub shader_storage_image_array_non_uniform_indexing: u32,
    pub shader_input_attachment_array_non_uniform_indexing: u32,
    pub shader_uniform_texel_buffer_array_non_uniform_indexing: u32,
    pub shader_storage_texel_buffer_array_non_uniform_indexing: u32,
    pub descriptor_binding_uniform_buffer_update_after_bind: u32,
    pub descriptor_binding_sampled_image_update_after_bind: u32,
    pub descriptor_binding_storage_image_update_after_bind: u32,
    pub descriptor_binding_storage_buffer_update_after_bind: u32,
    pub descriptor_binding_uniform_texel_buffer_update_after_bind: u32,
    pub descriptor_binding_storage_texel_buffer_update_after_bind: u32,
    pub descriptor_binding_update_unused_while_pending: u32,
    pub descriptor_binding_partially_bound: u32,
    pub descriptor_binding_variable_descriptor_count: u32,
    pub runtime_descriptor_array: u32,
    pub sampler_filter_minmax: u32,
    pub scalar_block_layout: u32,
    pub imageless_framebuffer: u32,
    pub uniform_buffer_standard_layout: u32,
    pub shader_subgroup_extended_types: u32,
    pub separate_depth_stencil_layouts: u32,
    pub host_query_reset: u32,
    pub timeline_semaphore: u32,
    pub buffer_device_address: u32,
    pub buffer_device_address_capture_replay: u32,
    pub buffer_device_address_multi_device: u32,
    pub vulkan_memory_model: u32,
    pub vulkan_memory_model_device_scope: u32,
    pub vulkan_memory_model_availability_visibility_chains: u32,
    pub shader_output_viewport_index: u32,
    pub shader_output_layer: u32,
    pub subgroup_broadcast_dynamic_id: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VkPhysicalDeviceFeatures {
    pub raw: [u32; 55],
}

/// Zero-based field indices in Vulkan's `VkPhysicalDeviceFeatures` layout.
pub(crate) const CORE_FEATURE_SAMPLER_ANISOTROPY: usize = 19;
pub(crate) const CORE_FEATURE_TEXTURE_COMPRESSION_BC: usize = 22;
pub(crate) const CORE_FEATURE_PIPELINE_STATISTICS_QUERY: usize = 24;

impl Default for VkPhysicalDeviceFeatures {
    fn default() -> Self {
        Self { raw: [0; 55] }
    }
}

#[repr(C)]
pub(crate) struct VkPhysicalDeviceFeatures2 {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub features: VkPhysicalDeviceFeatures,
}

impl Default for VkPhysicalDeviceVulkan12Features {
    fn default() -> Self {
        // SAFETY: all fields are plain integers and pointers; zero is the
        // Vulkan "disabled" representation for the feature chain.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub(crate) struct VkMemoryBarrier {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_access_mask: u32,
    pub dst_access_mask: u32,
}

#[repr(C)]
pub(crate) struct VkBufferMemoryBarrier {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_access_mask: u32,
    pub dst_access_mask: u32,
    pub src_queue_family_index: u32,
    pub dst_queue_family_index: u32,
    pub buffer: VkBuffer,
    pub offset: u64,
    pub size: u64,
}

#[repr(C)]
pub(crate) struct VkImageMemoryBarrier {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_access_mask: u32,
    pub dst_access_mask: u32,
    pub old_layout: i32,
    pub new_layout: i32,
    pub src_queue_family_index: u32,
    pub dst_queue_family_index: u32,
    pub image: VkImage,
    pub subresource_range: VkImageSubresourceRange,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkOffset2D {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkExtent2D {
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkRect2D {
    pub offset: VkOffset2D,
    pub extent: VkExtent2D,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkClearDepthStencilValue {
    pub depth: f32,
    pub stencil: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) union VkClearValue {
    pub color_float32: [f32; 4],
    pub color_uint32: [u32; 4],
    pub color_int32: [i32; 4],
    pub depth_stencil: VkClearDepthStencilValue,
}

impl Default for VkClearValue {
    fn default() -> Self {
        Self {
            depth_stencil: VkClearDepthStencilValue {
                depth: 0.0,
                stencil: 0,
            },
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkAttachmentDescription {
    pub flags: u32,
    pub format: i32,
    pub samples: i32,
    pub load_op: i32,
    pub store_op: i32,
    pub stencil_load_op: i32,
    pub stencil_store_op: i32,
    pub initial_layout: i32,
    pub final_layout: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkAttachmentReference {
    pub attachment: u32,
    pub layout: i32,
}

#[repr(C)]
pub(crate) struct VkSubpassDescription {
    pub flags: u32,
    pub pipeline_bind_point: i32,
    pub input_attachment_count: u32,
    pub p_input_attachments: *const VkAttachmentReference,
    pub color_attachment_count: u32,
    pub p_color_attachments: *const VkAttachmentReference,
    pub p_resolve_attachments: *const VkAttachmentReference,
    pub p_depth_stencil_attachment: *const VkAttachmentReference,
    pub preserve_attachment_count: u32,
    pub p_preserve_attachments: *const u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkSubpassDependency {
    pub src_subpass: u32,
    pub dst_subpass: u32,
    pub src_stage_mask: u32,
    pub dst_stage_mask: u32,
    pub src_access_mask: u32,
    pub dst_access_mask: u32,
    pub dependency_flags: u32,
}

#[repr(C)]
pub(crate) struct VkRenderPassCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub attachment_count: u32,
    pub attachments: *const VkAttachmentDescription,
    pub subpass_count: u32,
    pub subpasses: *const VkSubpassDescription,
    pub dependency_count: u32,
    pub dependencies: *const VkSubpassDependency,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkAttachmentDescription2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub format: i32,
    pub samples: i32,
    pub load_op: i32,
    pub store_op: i32,
    pub stencil_load_op: i32,
    pub stencil_store_op: i32,
    pub initial_layout: i32,
    pub final_layout: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkAttachmentReference2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub attachment: u32,
    pub layout: i32,
    pub aspect_mask: u32,
}

#[repr(C)]
pub(crate) struct VkSubpassDescription2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub pipeline_bind_point: i32,
    pub view_mask: u32,
    pub input_attachment_count: u32,
    pub p_input_attachments: *const VkAttachmentReference2,
    pub color_attachment_count: u32,
    pub p_color_attachments: *const VkAttachmentReference2,
    pub p_resolve_attachments: *const VkAttachmentReference2,
    pub p_depth_stencil_attachment: *const VkAttachmentReference2,
    pub preserve_attachment_count: u32,
    pub p_preserve_attachments: *const u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkSubpassDependency2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub src_subpass: u32,
    pub dst_subpass: u32,
    pub src_stage_mask: u32,
    pub dst_stage_mask: u32,
    pub src_access_mask: u32,
    pub dst_access_mask: u32,
    pub dependency_flags: u32,
    pub view_offset: i32,
}

#[repr(C)]
pub(crate) struct VkRenderPassCreateInfo2 {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub attachment_count: u32,
    pub attachments: *const VkAttachmentDescription2,
    pub subpass_count: u32,
    pub subpasses: *const VkSubpassDescription2,
    pub dependency_count: u32,
    pub dependencies: *const VkSubpassDependency2,
    pub correlated_view_mask_count: u32,
    pub correlated_view_masks: *const u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkSubpassDescriptionDepthStencilResolve {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub depth_resolve_mode: u32,
    pub stencil_resolve_mode: u32,
    pub p_depth_stencil_resolve_attachment: *const VkAttachmentReference2,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkPhysicalDeviceDepthStencilResolveProperties {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub supported_depth_resolve_modes: u32,
    pub supported_stencil_resolve_modes: u32,
    pub independent_resolve_none: u32,
    pub independent_resolve: u32,
}

#[repr(C)]
pub(crate) struct VkPhysicalDeviceProperties2 {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub properties: VkPhysicalDeviceProperties,
}

#[repr(C)]
pub(crate) struct VkFramebufferCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub render_pass: VkRenderPass,
    pub attachment_count: u32,
    pub attachments: *const VkImageView,
    pub width: u32,
    pub height: u32,
    pub layers: u32,
}

#[repr(C)]
pub(crate) struct VkRenderPassBeginInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub render_pass: VkRenderPass,
    pub framebuffer: VkFramebuffer,
    pub render_area: VkRect2D,
    pub clear_value_count: u32,
    pub clear_values: *const VkClearValue,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkOffset3D {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkBufferCopy {
    pub src_offset: u64,
    pub dst_offset: u64,
    pub size: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkImageSubresourceLayers {
    pub aspect_mask: u32,
    pub mip_level: u32,
    pub base_array_layer: u32,
    pub layer_count: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkBufferImageCopy {
    pub buffer_offset: u64,
    pub buffer_row_length: u32,
    pub buffer_image_height: u32,
    pub image_subresource: VkImageSubresourceLayers,
    pub image_offset: VkOffset3D,
    pub image_extent: VkExtent3D,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkImageCopy {
    pub src_subresource: VkImageSubresourceLayers,
    pub src_offset: VkOffset3D,
    pub dst_subresource: VkImageSubresourceLayers,
    pub dst_offset: VkOffset3D,
    pub extent: VkExtent3D,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkImageResolve {
    pub src_subresource: VkImageSubresourceLayers,
    pub src_offset: VkOffset3D,
    pub dst_subresource: VkImageSubresourceLayers,
    pub dst_offset: VkOffset3D,
    pub extent: VkExtent3D,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) union VkClearColorValue {
    pub float32: [f32; 4],
    pub int32: [i32; 4],
    pub uint32: [u32; 4],
}

impl Default for VkClearColorValue {
    fn default() -> Self {
        Self { uint32: [0; 4] }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VkExtensionProperties {
    pub extension_name: [c_char; 256],
    pub spec_version: u32,
}

impl Default for VkExtensionProperties {
    fn default() -> Self {
        Self {
            extension_name: [0; 256],
            spec_version: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VkLayerProperties {
    pub layer_name: [c_char; 256],
    pub spec_version: u32,
    pub impl_version: u32,
    pub description: [c_char; 256],
}

impl Default for VkLayerProperties {
    fn default() -> Self {
        Self {
            layer_name: [0; 256],
            spec_version: 0,
            impl_version: 0,
            description: [0; 256],
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkSurfaceCapabilitiesKHR {
    pub min_image_count: u32,
    pub max_image_count: u32,
    pub current_extent: VkExtent2D,
    pub min_image_extent: VkExtent2D,
    pub max_image_extent: VkExtent2D,
    pub max_image_array_layers: u32,
    pub supported_transforms: u32,
    pub current_transform: u32,
    pub supported_composite_alpha: u32,
    pub supported_usage_flags: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkSurfaceFormatKHR {
    pub format: i32,
    pub color_space: i32,
}

#[repr(C)]
pub(crate) struct VkWin32SurfaceCreateInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub hinstance: *mut c_void,
    pub hwnd: *mut c_void,
}

#[repr(C)]
pub(crate) struct VkAndroidSurfaceCreateInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub window: *mut c_void,
}

#[repr(C)]
pub(crate) struct VkSwapchainCreateInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub surface: VkSurfaceKHR,
    pub min_image_count: u32,
    pub image_format: i32,
    pub image_color_space: i32,
    pub image_extent: VkExtent2D,
    pub image_array_layers: u32,
    pub image_usage: u32,
    pub image_sharing_mode: i32,
    pub queue_family_index_count: u32,
    pub p_queue_family_indices: *const u32,
    pub pre_transform: u32,
    pub composite_alpha: u32,
    pub present_mode: i32,
    pub clipped: u32,
    pub old_swapchain: VkSwapchainKHR,
}

#[repr(C)]
pub(crate) struct VkPresentInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub wait_semaphore_count: u32,
    pub p_wait_semaphores: *const VkSemaphore,
    pub swapchain_count: u32,
    pub p_swapchains: *const VkSwapchainKHR,
    pub p_image_indices: *const u32,
    pub p_results: *mut VkResult,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkPhysicalDevicePresentIdFeaturesKHR {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub present_id: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkPhysicalDevicePresentWaitFeaturesKHR {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub present_wait: u32,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct VkPhysicalDeviceSwapchainMaintenance1FeaturesKHR {
    pub s_type: u32,
    pub p_next: *mut c_void,
    pub swapchain_maintenance_1: u32,
}

#[repr(C)]
pub(crate) struct VkPresentIdKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub swapchain_count: u32,
    pub p_present_ids: *const u64,
}

#[repr(C)]
pub(crate) struct VkSwapchainPresentFenceInfoKHR {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub swapchain_count: u32,
    pub p_fences: *const VkFence,
}

#[repr(C)]
pub(crate) struct VkShaderModuleCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub code_size: usize,
    pub p_code: *const u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct VkDescriptorSetLayoutBinding {
    pub binding: u32,
    pub descriptor_type: i32,
    pub descriptor_count: u32,
    pub stage_flags: u32,
    pub p_immutable_samplers: *const VkSampler,
}

#[repr(C)]
pub(crate) struct VkDescriptorSetLayoutCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub binding_count: u32,
    pub p_bindings: *const VkDescriptorSetLayoutBinding,
}

#[repr(C)]
pub(crate) struct VkDescriptorSetLayoutBindingFlagsCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub binding_count: u32,
    pub p_binding_flags: *const u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkPushConstantRange {
    pub stage_flags: u32,
    pub offset: u32,
    pub size: u32,
}

#[repr(C)]
pub(crate) struct VkPipelineLayoutCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub set_layout_count: u32,
    pub p_set_layouts: *const VkDescriptorSetLayout,
    pub push_constant_range_count: u32,
    pub p_push_constant_ranges: *const VkPushConstantRange,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkDescriptorPoolSize {
    pub descriptor_type: i32,
    pub descriptor_count: u32,
}

#[repr(C)]
pub(crate) struct VkDescriptorPoolCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub max_sets: u32,
    pub pool_size_count: u32,
    pub p_pool_sizes: *const VkDescriptorPoolSize,
}

#[repr(C)]
pub(crate) struct VkDescriptorSetAllocateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub descriptor_pool: VkDescriptorPool,
    pub descriptor_set_count: u32,
    pub p_set_layouts: *const VkDescriptorSetLayout,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkDescriptorBufferInfo {
    pub buffer: VkBuffer,
    pub offset: u64,
    pub range: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkDescriptorImageInfo {
    pub sampler: VkSampler,
    pub image_view: VkImageView,
    pub image_layout: i32,
}

#[repr(C)]
pub(crate) struct VkWriteDescriptorSet {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub dst_set: VkDescriptorSet,
    pub dst_binding: u32,
    pub dst_array_element: u32,
    pub descriptor_count: u32,
    pub descriptor_type: i32,
    pub p_image_info: *const VkDescriptorImageInfo,
    pub p_buffer_info: *const VkDescriptorBufferInfo,
    pub p_texel_buffer_view: *const c_void,
}

#[repr(C)]
pub(crate) struct VkPipelineShaderStageCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub stage: i32,
    pub module: VkShaderModule,
    pub p_name: *const c_char,
    pub p_specialization_info: *const c_void,
}

#[repr(C)]
pub(crate) struct VkComputePipelineCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub stage: VkPipelineShaderStageCreateInfo,
    pub layout: VkPipelineLayout,
    pub base_pipeline_handle: VkPipeline,
    pub base_pipeline_index: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkVertexInputBindingDescription {
    pub binding: u32,
    pub stride: u32,
    pub input_rate: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkVertexInputAttributeDescription {
    pub location: u32,
    pub binding: u32,
    pub format: i32,
    pub offset: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkViewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub min_depth: f32,
    pub max_depth: f32,
}

#[repr(C)]
pub(crate) struct VkPipelineVertexInputStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub vertex_binding_description_count: u32,
    pub p_vertex_binding_descriptions: *const VkVertexInputBindingDescription,
    pub vertex_attribute_description_count: u32,
    pub p_vertex_attribute_descriptions: *const VkVertexInputAttributeDescription,
}

#[repr(C)]
pub(crate) struct VkPipelineInputAssemblyStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub topology: i32,
    pub primitive_restart_enable: u32,
}

#[repr(C)]
pub(crate) struct VkPipelineViewportStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub viewport_count: u32,
    pub p_viewports: *const VkViewport,
    pub scissor_count: u32,
    pub p_scissors: *const VkRect2D,
}

#[repr(C)]
pub(crate) struct VkPipelineRasterizationStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub depth_clamp_enable: u32,
    pub rasterizer_discard_enable: u32,
    pub polygon_mode: i32,
    pub cull_mode: u32,
    pub front_face: i32,
    pub depth_bias_enable: u32,
    pub depth_bias_constant_factor: f32,
    pub depth_bias_clamp: f32,
    pub depth_bias_slope_factor: f32,
    pub line_width: f32,
}

#[repr(C)]
pub(crate) struct VkPipelineMultisampleStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub rasterization_samples: i32,
    pub sample_shading_enable: u32,
    pub min_sample_shading: f32,
    pub p_sample_mask: *const u32,
    pub alpha_to_coverage_enable: u32,
    pub alpha_to_one_enable: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkStencilOpState {
    pub fail_op: i32,
    pub pass_op: i32,
    pub depth_fail_op: i32,
    pub compare_op: i32,
    pub compare_mask: u32,
    pub write_mask: u32,
    pub reference: u32,
}

#[repr(C)]
pub(crate) struct VkPipelineDepthStencilStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub depth_test_enable: u32,
    pub depth_write_enable: u32,
    pub depth_compare_op: i32,
    pub depth_bounds_test_enable: u32,
    pub stencil_test_enable: u32,
    pub front: VkStencilOpState,
    pub back: VkStencilOpState,
    pub min_depth_bounds: f32,
    pub max_depth_bounds: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct VkPipelineColorBlendAttachmentState {
    pub blend_enable: u32,
    pub src_color_blend_factor: i32,
    pub dst_color_blend_factor: i32,
    pub color_blend_op: i32,
    pub src_alpha_blend_factor: i32,
    pub dst_alpha_blend_factor: i32,
    pub alpha_blend_op: i32,
    pub color_write_mask: u32,
}

#[repr(C)]
pub(crate) struct VkPipelineColorBlendStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub logic_op_enable: u32,
    pub logic_op: i32,
    pub attachment_count: u32,
    pub p_attachments: *const VkPipelineColorBlendAttachmentState,
    pub blend_constants: [f32; 4],
}

#[repr(C)]
pub(crate) struct VkPipelineDynamicStateCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub dynamic_state_count: u32,
    pub p_dynamic_states: *const i32,
}

#[repr(C)]
pub(crate) struct VkGraphicsPipelineCreateInfo {
    pub s_type: u32,
    pub p_next: *const c_void,
    pub flags: u32,
    pub stage_count: u32,
    pub p_stages: *const VkPipelineShaderStageCreateInfo,
    pub p_vertex_input_state: *const VkPipelineVertexInputStateCreateInfo,
    pub p_input_assembly_state: *const VkPipelineInputAssemblyStateCreateInfo,
    pub p_tessellation_state: *const c_void,
    pub p_viewport_state: *const VkPipelineViewportStateCreateInfo,
    pub p_rasterization_state: *const VkPipelineRasterizationStateCreateInfo,
    pub p_multisample_state: *const VkPipelineMultisampleStateCreateInfo,
    pub p_depth_stencil_state: *const VkPipelineDepthStencilStateCreateInfo,
    pub p_color_blend_state: *const VkPipelineColorBlendStateCreateInfo,
    pub p_dynamic_state: *const VkPipelineDynamicStateCreateInfo,
    pub layout: VkPipelineLayout,
    pub render_pass: VkRenderPass,
    pub subpass: u32,
    pub base_pipeline_handle: VkPipeline,
    pub base_pipeline_index: i32,
}

const _: () = {
    assert!(std::mem::size_of::<VkPhysicalDeviceProperties>() >= 824);
    assert!(std::mem::size_of::<VkPhysicalDeviceMemoryProperties>() == 520);
    assert!(std::mem::size_of::<VkPhysicalDeviceMemoryProperties2>() == 536);
    assert!(std::mem::size_of::<VkPhysicalDeviceMemoryBudgetPropertiesEXT>() == 272);
    assert!(std::mem::size_of::<VkQueueFamilyProperties>() == 24);
    assert!(std::mem::size_of::<VkLayerProperties>() == 520);
    assert!(std::mem::size_of::<VkDebugUtilsMessengerCreateInfoEXT>() == 48);
    assert!(std::mem::size_of::<VkDebugUtilsMessengerCallbackDataEXT>() == 96);
};

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    pub(crate) fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
}
