//! Explicit synchronization states and barrier descriptions.

use std::ops::BitOr;

use crate::error::RhiError;
use crate::handles::{BufferHandle, TextureHandle};
use crate::types::{TextureDesc, TextureDimension};

/// GPU pipeline stage mask used by execution dependencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PipelineStage(u32);

impl PipelineStage {
    pub const NONE: Self = Self(0);
    pub const DRAW_INDIRECT: Self = Self(1 << 0);
    pub const VERTEX_INPUT: Self = Self(1 << 1);
    pub const VERTEX_SHADER: Self = Self(1 << 2);
    pub const FRAGMENT_SHADER: Self = Self(1 << 3);
    pub const COMPUTE_SHADER: Self = Self(1 << 4);
    pub const DEPTH_STENCIL: Self = Self(1 << 5);
    pub const RENDER_TARGET: Self = Self(1 << 6);
    pub const TRANSFER: Self = Self(1 << 7);
    pub const ALL_COMMANDS: Self = Self(0xFF);

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOr for PipelineStage {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Memory access mask used by execution and visibility dependencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct AccessFlags(u32);

impl AccessFlags {
    pub const NONE: Self = Self(0);
    pub const INDIRECT_COMMAND_READ: Self = Self(1 << 0);
    pub const VERTEX_BUFFER_READ: Self = Self(1 << 1);
    pub const INDEX_BUFFER_READ: Self = Self(1 << 2);
    pub const UNIFORM_READ: Self = Self(1 << 3);
    pub const SHADER_SAMPLED_READ: Self = Self(1 << 4);
    pub const SHADER_STORAGE_READ: Self = Self(1 << 5);
    pub const SHADER_STORAGE_WRITE: Self = Self(1 << 6);
    pub const COLOR_ATTACHMENT_READ: Self = Self(1 << 7);
    pub const COLOR_ATTACHMENT_WRITE: Self = Self(1 << 8);
    pub const DEPTH_STENCIL_READ: Self = Self(1 << 9);
    pub const DEPTH_STENCIL_WRITE: Self = Self(1 << 10);
    pub const TRANSFER_READ: Self = Self(1 << 11);
    pub const TRANSFER_WRITE: Self = Self(1 << 12);
    /// Input attachment reads in a render pass subpass.
    pub const INPUT_ATTACHMENT_READ: Self = Self(1 << 13);

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOr for AccessFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Texture layout used by texture barriers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureLayout {
    Undefined,
    General,
    ColorAttachmentOptimal,
    DepthStencilAttachmentOptimal,
    DepthStencilReadOnlyOptimal,
    ShaderReadOnlyOptimal,
    TransferSrcOptimal,
    TransferDstOptimal,
    PresentSrc,
}

impl TextureLayout {
    pub const fn is_undefined(self) -> bool {
        matches!(self, Self::Undefined)
    }
}

/// Special semantics attached to a texture barrier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BarrierFlags(u32);

impl BarrierFlags {
    pub const NONE: Self = Self(0);
    /// Discard previous contents while transitioning layouts.
    pub const DISCARD: Self = Self(1 << 0);
    /// Hand off physical memory between aliased resources.
    pub const ALIASING: Self = Self(1 << 1);

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOr for BarrierFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Initial or current synchronization state of a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BufferState {
    pub stage: PipelineStage,
    pub access: AccessFlags,
}

impl BufferState {
    pub const fn new(stage: PipelineStage, access: AccessFlags) -> Self {
        Self { stage, access }
    }
}

/// Initial or current synchronization state of a texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextureState {
    pub stage: PipelineStage,
    pub access: AccessFlags,
    pub layout: TextureLayout,
}

impl TextureState {
    pub const fn new(stage: PipelineStage, access: AccessFlags, layout: TextureLayout) -> Self {
        Self {
            stage,
            access,
            layout,
        }
    }
}

/// Contiguous texture subresource range (mip and array-layer ranges).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubresourceRange {
    pub base_mip_level: u32,
    pub mip_level_count: u32,
    pub base_array_layer: u32,
    pub array_layer_count: u32,
}

impl SubresourceRange {
    pub const fn new(
        base_mip_level: u32,
        mip_level_count: u32,
        base_array_layer: u32,
        array_layer_count: u32,
    ) -> Self {
        Self {
            base_mip_level,
            mip_level_count,
            base_array_layer,
            array_layer_count,
        }
    }

    /// All mips and array layers of a texture with the given description.
    pub const fn whole(desc: &TextureDesc) -> Self {
        Self {
            base_mip_level: 0,
            mip_level_count: desc.mip_levels,
            base_array_layer: 0,
            array_layer_count: array_layer_count(desc),
        }
    }
}

/// Synchronizes all memory accesses within the specified stage/access masks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GlobalBarrier {
    pub sync_before: PipelineStage,
    pub sync_after: PipelineStage,
    pub access_before: AccessFlags,
    pub access_after: AccessFlags,
}

/// Synchronizes a byte range of a buffer.
///
/// `size == None` covers the range from `offset` to the end of the buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BufferBarrier {
    pub buffer: BufferHandle,
    pub offset: u64,
    pub size: Option<u64>,
    pub sync_before: PipelineStage,
    pub sync_after: PipelineStage,
    pub access_before: AccessFlags,
    pub access_after: AccessFlags,
}

/// Synchronizes a texture subresource range, optionally changing layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextureBarrier {
    pub texture: TextureHandle,
    pub range: SubresourceRange,
    pub sync_before: PipelineStage,
    pub sync_after: PipelineStage,
    pub access_before: AccessFlags,
    pub access_after: AccessFlags,
    pub layout_before: TextureLayout,
    pub layout_after: TextureLayout,
    pub flags: BarrierFlags,
}

/// One explicit barrier recorded into a command list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Barrier {
    Global(GlobalBarrier),
    Buffer(BufferBarrier),
    Texture(TextureBarrier),
}

pub(crate) const fn array_layer_count(desc: &TextureDesc) -> u32 {
    match desc.dimension {
        // 3D textures are addressed by depth slices, not array layers; a
        // barrier covers the whole 3D subresource set.
        TextureDimension::D3 => 1,
        TextureDimension::D1 | TextureDimension::D2 => desc.depth_or_layers,
    }
}

pub(crate) fn validate_buffer_barrier(barrier: &BufferBarrier, size: u64) -> Result<(), RhiError> {
    if barrier.offset >= size {
        return Err(RhiError::InvalidArgument(format!(
            "buffer barrier offset {} is outside buffer size {size}",
            barrier.offset
        )));
    }
    if let Some(length) = barrier.size {
        if length == 0 {
            return Err(RhiError::InvalidArgument(
                "buffer barrier size must be greater than zero".to_string(),
            ));
        }
        let end = barrier.offset.checked_add(length).ok_or_else(|| {
            RhiError::InvalidArgument("buffer barrier range overflows u64".to_string())
        })?;
        if end > size {
            return Err(RhiError::InvalidArgument(format!(
                "buffer barrier range [{}, {}) exceeds buffer size {size}",
                barrier.offset, end
            )));
        }
    }
    Ok(())
}

pub(crate) fn validate_subresource_range(
    range: &SubresourceRange,
    desc: &TextureDesc,
) -> Result<(), RhiError> {
    if range.mip_level_count == 0 {
        return Err(RhiError::InvalidArgument(
            "texture subresource mip level count must be greater than zero".to_string(),
        ));
    }
    let mip_end = range
        .base_mip_level
        .checked_add(range.mip_level_count)
        .ok_or_else(|| RhiError::InvalidArgument("mip range overflows u32".to_string()))?;
    if mip_end > desc.mip_levels {
        return Err(RhiError::InvalidArgument(format!(
            "texture mip range [{}, {}) exceeds {} mip levels",
            range.base_mip_level, mip_end, desc.mip_levels
        )));
    }
    if range.array_layer_count == 0 {
        return Err(RhiError::InvalidArgument(
            "texture subresource array layer count must be greater than zero".to_string(),
        ));
    }
    let layers = array_layer_count(desc);
    let layer_end = range
        .base_array_layer
        .checked_add(range.array_layer_count)
        .ok_or_else(|| RhiError::InvalidArgument("array layer range overflows u32".to_string()))?;
    if layer_end > layers {
        return Err(RhiError::InvalidArgument(format!(
            "texture array layer range [{}, {}) exceeds {layers} layers",
            range.base_array_layer, layer_end
        )));
    }
    Ok(())
}

pub(crate) fn validate_texture_barrier(
    barrier: &TextureBarrier,
    desc: &TextureDesc,
) -> Result<(), RhiError> {
    validate_subresource_range(&barrier.range, desc)?;
    if barrier.layout_after.is_undefined() {
        return Err(RhiError::InvalidArgument(
            "texture barrier target layout must not be Undefined".to_string(),
        ));
    }
    if barrier.flags.contains(BarrierFlags::DISCARD)
        && barrier.layout_before == barrier.layout_after
    {
        return Err(RhiError::InvalidArgument(
            "discard barrier must change texture layout".to_string(),
        ));
    }
    Ok(())
}
