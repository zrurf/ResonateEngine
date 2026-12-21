//! Core RHI enum to Vulkan enum conversions.

use resonate_rhi::{
    AccessFlags, AddressMode, AttachmentLoadOp, AttachmentStoreOp, BindingType, BlendFactor,
    BlendOperation, BorderColor, ColorSpace, CompareOp, CullMode, DynamicState, FilterMode,
    FrontFace, IndexFormat, PipelineStage, PolygonMode, PresentMode, PrimitiveTopology, RhiError,
    ShaderStageFlags, TextureAspect, TextureDimension, TextureFormat, TextureLayout, TextureUsage,
    TextureViewType, VertexFormat,
};

use crate::ffi::{
    VK_ACCESS_COLOR_ATTACHMENT_READ_BIT, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
    VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT, VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT,
    VK_ACCESS_INDEX_READ_BIT, VK_ACCESS_INDIRECT_COMMAND_READ_BIT,
    VK_ACCESS_INPUT_ATTACHMENT_READ_BIT, VK_ACCESS_SHADER_READ_BIT, VK_ACCESS_SHADER_WRITE_BIT,
    VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_TRANSFER_WRITE_BIT, VK_ACCESS_UNIFORM_READ_BIT,
    VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT, VK_ATTACHMENT_LOAD_OP_CLEAR,
    VK_ATTACHMENT_LOAD_OP_DONT_CARE, VK_ATTACHMENT_LOAD_OP_LOAD, VK_ATTACHMENT_STORE_OP_DONT_CARE,
    VK_ATTACHMENT_STORE_OP_STORE, VK_BLEND_FACTOR_DST_ALPHA, VK_BLEND_FACTOR_DST_COLOR,
    VK_BLEND_FACTOR_ONE, VK_BLEND_FACTOR_ONE_MINUS_DST_ALPHA, VK_BLEND_FACTOR_ONE_MINUS_DST_COLOR,
    VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA, VK_BLEND_FACTOR_ONE_MINUS_SRC_COLOR,
    VK_BLEND_FACTOR_SRC_ALPHA, VK_BLEND_FACTOR_SRC_COLOR, VK_BLEND_FACTOR_ZERO, VK_BLEND_OP_ADD,
    VK_BLEND_OP_MAX, VK_BLEND_OP_MIN, VK_BLEND_OP_REVERSE_SUBTRACT, VK_BLEND_OP_SUBTRACT,
    VK_BORDER_COLOR_FLOAT_OPAQUE_BLACK, VK_BORDER_COLOR_FLOAT_OPAQUE_WHITE,
    VK_BORDER_COLOR_FLOAT_TRANSPARENT_BLACK, VK_COLOR_SPACE_DISPLAY_P3_NONLINEAR_EXT,
    VK_COLOR_SPACE_EXTENDED_SRGB_LINEAR_EXT, VK_COLOR_SPACE_HDR10_ST2084_EXT,
    VK_COLOR_SPACE_SRGB_NONLINEAR_KHR, VK_COMPARE_OP_ALWAYS, VK_COMPARE_OP_EQUAL,
    VK_COMPARE_OP_GREATER, VK_COMPARE_OP_GREATER_OR_EQUAL, VK_COMPARE_OP_LESS,
    VK_COMPARE_OP_LESS_OR_EQUAL, VK_COMPARE_OP_NEVER, VK_COMPARE_OP_NOT_EQUAL,
    VK_CULL_MODE_BACK_BIT, VK_CULL_MODE_FRONT_BIT, VK_CULL_MODE_NONE,
    VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER, VK_DESCRIPTOR_TYPE_INPUT_ATTACHMENT,
    VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE, VK_DESCRIPTOR_TYPE_SAMPLER,
    VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, VK_DESCRIPTOR_TYPE_STORAGE_BUFFER_DYNAMIC,
    VK_DESCRIPTOR_TYPE_STORAGE_IMAGE, VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,
    VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC, VK_DYNAMIC_STATE_BLEND_CONSTANTS,
    VK_DYNAMIC_STATE_DEPTH_BOUNDS, VK_DYNAMIC_STATE_SCISSOR, VK_DYNAMIC_STATE_STENCIL_REFERENCE,
    VK_DYNAMIC_STATE_VIEWPORT, VK_FILTER_LINEAR, VK_FILTER_NEAREST, VK_FORMAT_B8G8R8A8_SRGB,
    VK_FORMAT_B8G8R8A8_UNORM, VK_FORMAT_D24_UNORM_S8_UINT, VK_FORMAT_D32_SFLOAT,
    VK_FORMAT_R8_UNORM, VK_FORMAT_R8G8B8A8_SRGB, VK_FORMAT_R8G8B8A8_UINT, VK_FORMAT_R8G8B8A8_UNORM,
    VK_FORMAT_R16_SFLOAT, VK_FORMAT_R16G16_SFLOAT, VK_FORMAT_R16G16_UINT,
    VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_R16G16B16A16_UINT, VK_FORMAT_R32_SFLOAT,
    VK_FORMAT_R32_UINT, VK_FORMAT_R32G32_SFLOAT, VK_FORMAT_R32G32_UINT, VK_FORMAT_R32G32B32_SFLOAT,
    VK_FORMAT_R32G32B32_UINT, VK_FORMAT_R32G32B32A32_SFLOAT, VK_FORMAT_R32G32B32A32_UINT,
    VK_FRONT_FACE_CLOCKWISE, VK_FRONT_FACE_COUNTER_CLOCKWISE, VK_IMAGE_ASPECT_COLOR_BIT,
    VK_IMAGE_ASPECT_DEPTH_BIT, VK_IMAGE_ASPECT_STENCIL_BIT,
    VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL, VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
    VK_IMAGE_LAYOUT_DEPTH_STENCIL_READ_ONLY_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL,
    VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
    VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
    VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_TYPE_1D, VK_IMAGE_TYPE_2D, VK_IMAGE_TYPE_3D,
    VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT,
    VK_IMAGE_USAGE_INPUT_ATTACHMENT_BIT, VK_IMAGE_USAGE_SAMPLED_BIT, VK_IMAGE_USAGE_STORAGE_BIT,
    VK_IMAGE_USAGE_TRANSFER_DST_BIT, VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
    VK_IMAGE_USAGE_TRANSIENT_ATTACHMENT_BIT, VK_IMAGE_VIEW_TYPE_1D, VK_IMAGE_VIEW_TYPE_2D,
    VK_IMAGE_VIEW_TYPE_2D_ARRAY, VK_IMAGE_VIEW_TYPE_3D, VK_IMAGE_VIEW_TYPE_CUBE,
    VK_IMAGE_VIEW_TYPE_CUBE_ARRAY, VK_INDEX_TYPE_UINT16, VK_INDEX_TYPE_UINT32,
    VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
    VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_DRAW_INDIRECT_BIT,
    VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT, VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
    VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
    VK_PIPELINE_STAGE_VERTEX_INPUT_BIT, VK_PIPELINE_STAGE_VERTEX_SHADER_BIT, VK_POLYGON_MODE_FILL,
    VK_POLYGON_MODE_LINE, VK_PRESENT_MODE_FIFO_KHR, VK_PRESENT_MODE_FIFO_RELAXED_KHR,
    VK_PRESENT_MODE_IMMEDIATE_KHR, VK_PRESENT_MODE_MAILBOX_KHR, VK_PRIMITIVE_TOPOLOGY_LINE_LIST,
    VK_PRIMITIVE_TOPOLOGY_LINE_STRIP, VK_PRIMITIVE_TOPOLOGY_POINT_LIST,
    VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST, VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP,
    VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER, VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
    VK_SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT, VK_SAMPLER_ADDRESS_MODE_REPEAT,
    VK_SAMPLER_MIPMAP_MODE_LINEAR, VK_SAMPLER_MIPMAP_MODE_NEAREST, VK_SHADER_STAGE_COMPUTE_BIT,
    VK_SHADER_STAGE_FRAGMENT_BIT, VK_SHADER_STAGE_VERTEX_BIT,
};

pub(crate) fn vk_format(format: TextureFormat) -> Result<i32, RhiError> {
    Ok(match format {
        TextureFormat::R8Unorm => VK_FORMAT_R8_UNORM,
        TextureFormat::Rgba8Unorm => VK_FORMAT_R8G8B8A8_UNORM,
        TextureFormat::Rgba8UnormSrgb => VK_FORMAT_R8G8B8A8_SRGB,
        TextureFormat::Bgra8Unorm => VK_FORMAT_B8G8R8A8_UNORM,
        TextureFormat::Bgra8UnormSrgb => VK_FORMAT_B8G8R8A8_SRGB,
        TextureFormat::R16Float => VK_FORMAT_R16_SFLOAT,
        TextureFormat::Rg16Float => VK_FORMAT_R16G16_SFLOAT,
        TextureFormat::Rgba16Float => VK_FORMAT_R16G16B16A16_SFLOAT,
        TextureFormat::R32Float => VK_FORMAT_R32_SFLOAT,
        TextureFormat::Rg32Float => VK_FORMAT_R32G32_SFLOAT,
        TextureFormat::Rgba32Float => VK_FORMAT_R32G32B32A32_SFLOAT,
        TextureFormat::R32Uint => VK_FORMAT_R32_UINT,
        TextureFormat::D32Float => VK_FORMAT_D32_SFLOAT,
        TextureFormat::D24UnormS8Uint => VK_FORMAT_D24_UNORM_S8_UINT,
    })
}

pub(crate) fn texture_format_from_vk(format: i32) -> Option<TextureFormat> {
    Some(match format {
        VK_FORMAT_R8_UNORM => TextureFormat::R8Unorm,
        VK_FORMAT_R8G8B8A8_UNORM => TextureFormat::Rgba8Unorm,
        VK_FORMAT_R8G8B8A8_SRGB => TextureFormat::Rgba8UnormSrgb,
        VK_FORMAT_B8G8R8A8_UNORM => TextureFormat::Bgra8Unorm,
        VK_FORMAT_B8G8R8A8_SRGB => TextureFormat::Bgra8UnormSrgb,
        VK_FORMAT_R16_SFLOAT => TextureFormat::R16Float,
        VK_FORMAT_R16G16_SFLOAT => TextureFormat::Rg16Float,
        VK_FORMAT_R16G16B16A16_SFLOAT => TextureFormat::Rgba16Float,
        VK_FORMAT_R32_SFLOAT => TextureFormat::R32Float,
        VK_FORMAT_R32G32_SFLOAT => TextureFormat::Rg32Float,
        VK_FORMAT_R32G32B32A32_SFLOAT => TextureFormat::Rgba32Float,
        VK_FORMAT_R32_UINT => TextureFormat::R32Uint,
        _ => return None,
    })
}

pub(crate) fn vk_color_space(color_space: ColorSpace) -> i32 {
    match color_space {
        ColorSpace::SrgbNonLinear => VK_COLOR_SPACE_SRGB_NONLINEAR_KHR,
        ColorSpace::ExtendedSrgbLinear => VK_COLOR_SPACE_EXTENDED_SRGB_LINEAR_EXT,
        ColorSpace::Hdr10St2084 => VK_COLOR_SPACE_HDR10_ST2084_EXT,
        ColorSpace::DisplayP3 => VK_COLOR_SPACE_DISPLAY_P3_NONLINEAR_EXT,
    }
}

pub(crate) fn color_space_from_vk(color_space: i32) -> Option<ColorSpace> {
    Some(match color_space {
        VK_COLOR_SPACE_SRGB_NONLINEAR_KHR => ColorSpace::SrgbNonLinear,
        VK_COLOR_SPACE_EXTENDED_SRGB_LINEAR_EXT => ColorSpace::ExtendedSrgbLinear,
        VK_COLOR_SPACE_HDR10_ST2084_EXT => ColorSpace::Hdr10St2084,
        VK_COLOR_SPACE_DISPLAY_P3_NONLINEAR_EXT => ColorSpace::DisplayP3,
        _ => return None,
    })
}

pub(crate) fn vk_present_mode(present_mode: PresentMode) -> i32 {
    match present_mode {
        PresentMode::Fifo => VK_PRESENT_MODE_FIFO_KHR,
        PresentMode::FifoRelaxed => VK_PRESENT_MODE_FIFO_RELAXED_KHR,
        PresentMode::Mailbox => VK_PRESENT_MODE_MAILBOX_KHR,
        PresentMode::Immediate => VK_PRESENT_MODE_IMMEDIATE_KHR,
    }
}

pub(crate) fn present_mode_from_vk(present_mode: i32) -> Option<PresentMode> {
    Some(match present_mode {
        VK_PRESENT_MODE_FIFO_KHR => PresentMode::Fifo,
        VK_PRESENT_MODE_FIFO_RELAXED_KHR => PresentMode::FifoRelaxed,
        VK_PRESENT_MODE_MAILBOX_KHR => PresentMode::Mailbox,
        VK_PRESENT_MODE_IMMEDIATE_KHR => PresentMode::Immediate,
        _ => return None,
    })
}

pub(crate) fn vk_image_type(dimension: TextureDimension) -> Result<i32, RhiError> {
    Ok(match dimension {
        TextureDimension::D1 => VK_IMAGE_TYPE_1D,
        TextureDimension::D2 => VK_IMAGE_TYPE_2D,
        TextureDimension::D3 => VK_IMAGE_TYPE_3D,
    })
}

pub(crate) fn vk_sample_count(sample_count: u8) -> Result<i32, RhiError> {
    match sample_count {
        1 => Ok(1),
        2 => Ok(2),
        4 => Ok(4),
        8 => Ok(8),
        other => Err(RhiError::BackendInitFailed(format!(
            "unsupported Vulkan sample count {other}"
        ))),
    }
}

pub(crate) fn vk_image_usage(usage: TextureUsage) -> u32 {
    let mut flags = 0u32;
    if usage.contains(TextureUsage::SAMPLED) {
        flags |= VK_IMAGE_USAGE_SAMPLED_BIT;
    }
    if usage.contains(TextureUsage::STORAGE) {
        flags |= VK_IMAGE_USAGE_STORAGE_BIT;
    }
    if usage.contains(TextureUsage::COLOR_ATTACHMENT) {
        flags |= VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
    }
    if usage.contains(TextureUsage::DEPTH_STENCIL_ATTACHMENT) {
        flags |= VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT;
    }
    if usage.contains(TextureUsage::COPY_SRC) {
        flags |= VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
    }
    if usage.contains(TextureUsage::COPY_DST) {
        flags |= VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    }
    if usage.contains(TextureUsage::TRANSIENT_ATTACHMENT) {
        flags |= VK_IMAGE_USAGE_TRANSIENT_ATTACHMENT_BIT;
    }
    if usage.contains(TextureUsage::INPUT_ATTACHMENT) {
        flags |= VK_IMAGE_USAGE_INPUT_ATTACHMENT_BIT;
    }
    if flags == 0 {
        flags = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    }
    flags
}

pub(crate) fn texture_usage_from_vk(flags: u32) -> TextureUsage {
    let mut usage = TextureUsage::NONE;
    if flags & VK_IMAGE_USAGE_SAMPLED_BIT != 0 {
        usage = usage | TextureUsage::SAMPLED;
    }
    if flags & VK_IMAGE_USAGE_STORAGE_BIT != 0 {
        usage = usage | TextureUsage::STORAGE;
    }
    if flags & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT != 0 {
        usage = usage | TextureUsage::COLOR_ATTACHMENT;
    }
    if flags & VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT != 0 {
        usage = usage | TextureUsage::DEPTH_STENCIL_ATTACHMENT;
    }
    if flags & VK_IMAGE_USAGE_TRANSFER_SRC_BIT != 0 {
        usage = usage | TextureUsage::COPY_SRC;
    }
    if flags & VK_IMAGE_USAGE_TRANSFER_DST_BIT != 0 {
        usage = usage | TextureUsage::COPY_DST;
    }
    if flags & VK_IMAGE_USAGE_TRANSIENT_ATTACHMENT_BIT != 0 {
        usage = usage | TextureUsage::TRANSIENT_ATTACHMENT;
    }
    if flags & VK_IMAGE_USAGE_INPUT_ATTACHMENT_BIT != 0 {
        usage = usage | TextureUsage::INPUT_ATTACHMENT;
    }
    usage
}

pub(crate) fn vk_view_type(view_type: TextureViewType) -> Result<i32, RhiError> {
    Ok(match view_type {
        TextureViewType::D1 => VK_IMAGE_VIEW_TYPE_1D,
        TextureViewType::D2 => VK_IMAGE_VIEW_TYPE_2D,
        TextureViewType::D2Array => VK_IMAGE_VIEW_TYPE_2D_ARRAY,
        TextureViewType::D3 => VK_IMAGE_VIEW_TYPE_3D,
        TextureViewType::Cube => VK_IMAGE_VIEW_TYPE_CUBE,
        TextureViewType::CubeArray => VK_IMAGE_VIEW_TYPE_CUBE_ARRAY,
    })
}

pub(crate) fn vk_image_aspect(aspect: TextureAspect) -> u32 {
    match aspect {
        TextureAspect::Color => VK_IMAGE_ASPECT_COLOR_BIT,
        TextureAspect::Depth => VK_IMAGE_ASPECT_DEPTH_BIT,
        TextureAspect::Stencil => VK_IMAGE_ASPECT_STENCIL_BIT,
        TextureAspect::DepthStencil => VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT,
    }
}

pub(crate) fn vk_filter(filter: FilterMode) -> i32 {
    match filter {
        FilterMode::Nearest => VK_FILTER_NEAREST,
        FilterMode::Linear => VK_FILTER_LINEAR,
    }
}

pub(crate) fn vk_mipmap_mode(filter: FilterMode) -> i32 {
    match filter {
        FilterMode::Nearest => VK_SAMPLER_MIPMAP_MODE_NEAREST,
        FilterMode::Linear => VK_SAMPLER_MIPMAP_MODE_LINEAR,
    }
}

pub(crate) fn vk_address_mode(mode: AddressMode) -> i32 {
    match mode {
        AddressMode::ClampToEdge => VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_EDGE,
        AddressMode::Repeat => VK_SAMPLER_ADDRESS_MODE_REPEAT,
        AddressMode::MirrorRepeat => VK_SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT,
        AddressMode::ClampToBorder => VK_SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER,
    }
}

pub(crate) fn vk_border_color(color: BorderColor) -> i32 {
    match color {
        BorderColor::TransparentBlack => VK_BORDER_COLOR_FLOAT_TRANSPARENT_BLACK,
        BorderColor::OpaqueBlack => VK_BORDER_COLOR_FLOAT_OPAQUE_BLACK,
        BorderColor::OpaqueWhite => VK_BORDER_COLOR_FLOAT_OPAQUE_WHITE,
    }
}

pub(crate) fn vk_compare_op(op: CompareOp) -> i32 {
    match op {
        CompareOp::Never => VK_COMPARE_OP_NEVER,
        CompareOp::Less => VK_COMPARE_OP_LESS,
        CompareOp::Equal => VK_COMPARE_OP_EQUAL,
        CompareOp::LessOrEqual => VK_COMPARE_OP_LESS_OR_EQUAL,
        CompareOp::Greater => VK_COMPARE_OP_GREATER,
        CompareOp::NotEqual => VK_COMPARE_OP_NOT_EQUAL,
        CompareOp::GreaterOrEqual => VK_COMPARE_OP_GREATER_OR_EQUAL,
        CompareOp::Always => VK_COMPARE_OP_ALWAYS,
    }
}

pub(crate) fn vk_shader_stage_flags(flags: ShaderStageFlags) -> u32 {
    let mut mask = 0u32;
    let bits = flags.bits();
    if bits & ShaderStageFlags::VERTEX.bits() != 0 {
        mask |= VK_SHADER_STAGE_VERTEX_BIT;
    }
    if bits & ShaderStageFlags::FRAGMENT.bits() != 0 {
        mask |= VK_SHADER_STAGE_FRAGMENT_BIT;
    }
    if bits & ShaderStageFlags::COMPUTE.bits() != 0 {
        mask |= VK_SHADER_STAGE_COMPUTE_BIT;
    }
    mask
}

pub(crate) fn vk_descriptor_type(kind: BindingType, dynamic_offset: bool) -> i32 {
    match kind {
        BindingType::UniformBuffer if dynamic_offset => VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC,
        BindingType::UniformBuffer => VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER,
        BindingType::StorageBuffer if dynamic_offset => VK_DESCRIPTOR_TYPE_STORAGE_BUFFER_DYNAMIC,
        BindingType::StorageBuffer => VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        BindingType::SampledTexture => VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE,
        BindingType::StorageTexture => VK_DESCRIPTOR_TYPE_STORAGE_IMAGE,
        BindingType::Sampler => VK_DESCRIPTOR_TYPE_SAMPLER,
        BindingType::CombinedImageSampler => VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER,
        BindingType::InputAttachment => VK_DESCRIPTOR_TYPE_INPUT_ATTACHMENT,
    }
}

pub(crate) fn vk_vertex_format(format: VertexFormat) -> i32 {
    match format {
        VertexFormat::Float32 => VK_FORMAT_R32_SFLOAT,
        VertexFormat::Float32x2 => VK_FORMAT_R32G32_SFLOAT,
        VertexFormat::Float32x3 => VK_FORMAT_R32G32B32_SFLOAT,
        VertexFormat::Float32x4 => VK_FORMAT_R32G32B32A32_SFLOAT,
        VertexFormat::Uint32 => VK_FORMAT_R32_UINT,
        VertexFormat::Uint32x2 => VK_FORMAT_R32G32_UINT,
        VertexFormat::Uint32x3 => VK_FORMAT_R32G32B32_UINT,
        VertexFormat::Uint32x4 => VK_FORMAT_R32G32B32A32_UINT,
        VertexFormat::Uint8x4 => VK_FORMAT_R8G8B8A8_UINT,
        VertexFormat::Uint16x2 => VK_FORMAT_R16G16_UINT,
        VertexFormat::Uint16x4 => VK_FORMAT_R16G16B16A16_UINT,
    }
}

pub(crate) fn vk_primitive_topology(topology: PrimitiveTopology) -> i32 {
    match topology {
        PrimitiveTopology::PointList => VK_PRIMITIVE_TOPOLOGY_POINT_LIST,
        PrimitiveTopology::LineList => VK_PRIMITIVE_TOPOLOGY_LINE_LIST,
        PrimitiveTopology::LineStrip => VK_PRIMITIVE_TOPOLOGY_LINE_STRIP,
        PrimitiveTopology::TriangleList => VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
        PrimitiveTopology::TriangleStrip => VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP,
    }
}

pub(crate) fn vk_cull_mode(mode: CullMode) -> u32 {
    match mode {
        CullMode::None => VK_CULL_MODE_NONE,
        CullMode::Front => VK_CULL_MODE_FRONT_BIT,
        CullMode::Back => VK_CULL_MODE_BACK_BIT,
    }
}

pub(crate) fn vk_front_face(face: FrontFace) -> i32 {
    match face {
        FrontFace::Ccw => VK_FRONT_FACE_COUNTER_CLOCKWISE,
        FrontFace::Cw => VK_FRONT_FACE_CLOCKWISE,
    }
}

pub(crate) fn vk_polygon_mode(mode: PolygonMode) -> i32 {
    match mode {
        PolygonMode::Fill => VK_POLYGON_MODE_FILL,
        PolygonMode::Line => VK_POLYGON_MODE_LINE,
    }
}

pub(crate) fn vk_blend_factor(factor: BlendFactor) -> i32 {
    match factor {
        BlendFactor::Zero => VK_BLEND_FACTOR_ZERO,
        BlendFactor::One => VK_BLEND_FACTOR_ONE,
        BlendFactor::SrcColor => VK_BLEND_FACTOR_SRC_COLOR,
        BlendFactor::OneMinusSrcColor => VK_BLEND_FACTOR_ONE_MINUS_SRC_COLOR,
        BlendFactor::SrcAlpha => VK_BLEND_FACTOR_SRC_ALPHA,
        BlendFactor::OneMinusSrcAlpha => VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA,
        BlendFactor::DstColor => VK_BLEND_FACTOR_DST_COLOR,
        BlendFactor::OneMinusDstColor => VK_BLEND_FACTOR_ONE_MINUS_DST_COLOR,
        BlendFactor::DstAlpha => VK_BLEND_FACTOR_DST_ALPHA,
        BlendFactor::OneMinusDstAlpha => VK_BLEND_FACTOR_ONE_MINUS_DST_ALPHA,
    }
}

pub(crate) fn vk_blend_operation(operation: BlendOperation) -> i32 {
    match operation {
        BlendOperation::Add => VK_BLEND_OP_ADD,
        BlendOperation::Subtract => VK_BLEND_OP_SUBTRACT,
        BlendOperation::ReverseSubtract => VK_BLEND_OP_REVERSE_SUBTRACT,
        BlendOperation::Min => VK_BLEND_OP_MIN,
        BlendOperation::Max => VK_BLEND_OP_MAX,
    }
}

pub(crate) fn vk_index_type(format: IndexFormat) -> i32 {
    match format {
        IndexFormat::Uint16 => VK_INDEX_TYPE_UINT16,
        IndexFormat::Uint32 => VK_INDEX_TYPE_UINT32,
    }
}

pub(crate) fn vk_dynamic_state(state: DynamicState) -> Option<i32> {
    Some(match state {
        DynamicState::Viewport => VK_DYNAMIC_STATE_VIEWPORT,
        DynamicState::Scissor => VK_DYNAMIC_STATE_SCISSOR,
        DynamicState::BlendConstants => VK_DYNAMIC_STATE_BLEND_CONSTANTS,
        DynamicState::StencilReference => VK_DYNAMIC_STATE_STENCIL_REFERENCE,
        DynamicState::DepthBounds => VK_DYNAMIC_STATE_DEPTH_BOUNDS,
        DynamicState::CullMode | DynamicState::FrontFace | DynamicState::PrimitiveTopology => {
            return None;
        }
    })
}

pub(crate) fn vk_pipeline_stage(stage: PipelineStage) -> u32 {
    let mut mask = 0u32;
    let bits = stage.bits();
    if bits & 0x01 != 0 {
        mask |= VK_PIPELINE_STAGE_DRAW_INDIRECT_BIT;
    }
    if bits & 0x02 != 0 {
        mask |= VK_PIPELINE_STAGE_VERTEX_INPUT_BIT;
    }
    if bits & 0x04 != 0 {
        mask |= VK_PIPELINE_STAGE_VERTEX_SHADER_BIT;
    }
    if bits & 0x08 != 0 {
        mask |= VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT;
    }
    if bits & 0x10 != 0 {
        mask |= VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT;
    }
    if bits & 0x20 != 0 {
        mask |=
            VK_PIPELINE_STAGE_EARLY_FRAGMENT_TESTS_BIT | VK_PIPELINE_STAGE_LATE_FRAGMENT_TESTS_BIT;
    }
    if bits & 0x40 != 0 {
        mask |= VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
    }
    if bits & 0x80 != 0 {
        mask |= VK_PIPELINE_STAGE_TRANSFER_BIT;
    }
    if bits & 0xFF == 0xFF {
        mask |= VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    }
    mask
}

pub(crate) fn vk_access_flags(access: AccessFlags) -> u32 {
    let mut mask = 0u32;
    let bits = access.bits();
    if bits & 0x01 != 0 {
        mask |= VK_ACCESS_INDIRECT_COMMAND_READ_BIT;
    }
    if bits & 0x02 != 0 {
        mask |= VK_ACCESS_VERTEX_ATTRIBUTE_READ_BIT;
    }
    if bits & 0x04 != 0 {
        mask |= VK_ACCESS_INDEX_READ_BIT;
    }
    if bits & 0x08 != 0 {
        mask |= VK_ACCESS_UNIFORM_READ_BIT;
    }
    if bits & 0x10 != 0 {
        mask |= VK_ACCESS_SHADER_READ_BIT;
    }
    if bits & 0x20 != 0 {
        mask |= VK_ACCESS_SHADER_READ_BIT;
    }
    if bits & 0x40 != 0 {
        mask |= VK_ACCESS_SHADER_WRITE_BIT;
    }
    if bits & 0x80 != 0 {
        mask |= VK_ACCESS_COLOR_ATTACHMENT_READ_BIT;
    }
    if bits & 0x100 != 0 {
        mask |= VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
    }
    if bits & 0x200 != 0 {
        mask |= VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_READ_BIT;
    }
    if bits & 0x400 != 0 {
        mask |= VK_ACCESS_DEPTH_STENCIL_ATTACHMENT_WRITE_BIT;
    }
    if bits & 0x800 != 0 {
        mask |= VK_ACCESS_TRANSFER_READ_BIT;
    }
    if bits & 0x1000 != 0 {
        mask |= VK_ACCESS_TRANSFER_WRITE_BIT;
    }
    if bits & 0x2000 != 0 {
        mask |= VK_ACCESS_INPUT_ATTACHMENT_READ_BIT;
    }
    mask
}

pub(crate) fn vk_image_layout(layout: TextureLayout) -> i32 {
    match layout {
        TextureLayout::Undefined => VK_IMAGE_LAYOUT_UNDEFINED,
        TextureLayout::General => VK_IMAGE_LAYOUT_GENERAL,
        TextureLayout::ColorAttachmentOptimal => VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
        TextureLayout::DepthStencilAttachmentOptimal => {
            VK_IMAGE_LAYOUT_DEPTH_STENCIL_ATTACHMENT_OPTIMAL
        }
        TextureLayout::DepthStencilReadOnlyOptimal => {
            VK_IMAGE_LAYOUT_DEPTH_STENCIL_READ_ONLY_OPTIMAL
        }
        TextureLayout::ShaderReadOnlyOptimal => VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL,
        TextureLayout::TransferSrcOptimal => VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        TextureLayout::TransferDstOptimal => VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
        TextureLayout::PresentSrc => VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
    }
}

pub(crate) fn vk_format_aspect_mask(format: TextureFormat) -> u32 {
    if !format.is_depth_stencil() {
        VK_IMAGE_ASPECT_COLOR_BIT
    } else if format.has_stencil() {
        VK_IMAGE_ASPECT_DEPTH_BIT | VK_IMAGE_ASPECT_STENCIL_BIT
    } else {
        VK_IMAGE_ASPECT_DEPTH_BIT
    }
}

pub(crate) fn vk_load_op(op: AttachmentLoadOp) -> i32 {
    match op {
        AttachmentLoadOp::Load => VK_ATTACHMENT_LOAD_OP_LOAD,
        AttachmentLoadOp::Clear => VK_ATTACHMENT_LOAD_OP_CLEAR,
        AttachmentLoadOp::DontCare => VK_ATTACHMENT_LOAD_OP_DONT_CARE,
    }
}

pub(crate) fn vk_store_op(op: AttachmentStoreOp) -> i32 {
    match op {
        AttachmentStoreOp::Store => VK_ATTACHMENT_STORE_OP_STORE,
        AttachmentStoreOp::DontCare => VK_ATTACHMENT_STORE_OP_DONT_CARE,
    }
}
