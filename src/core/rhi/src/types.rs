//! Core RHI descriptions, capabilities, formats, and flags.

use std::ops::BitOr;

use crate::sync::{AccessFlags, BufferState, PipelineStage, TextureState};

pub use crate::error::BackendKind;

/// Queue capability class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueKind {
    Graphics,
    Compute,
    Transfer,
}

/// Memory class for a resource allocation request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemoryKind {
    /// Device-local memory optimized for GPU access.
    DeviceLocal,
    /// Host-visible memory optimized for CPU uploads.
    Upload,
    /// Host-visible memory optimized for CPU readback.
    Readback,
    /// Lazily allocated memory for transient render attachments. Backends use
    /// a lazily allocated heap type when available and never expose contents
    /// outside the render pass that writes them.
    Lazy,
}

/// Graphics backend adapter class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceType {
    DiscreteGpu,
    IntegratedGpu,
    VirtualGpu,
    Cpu,
    Other,
}

/// Bit flags describing allowed buffer usages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BufferUsage(u32);

impl BufferUsage {
    pub const NONE: Self = Self(0);
    pub const VERTEX: Self = Self(1 << 0);
    pub const INDEX: Self = Self(1 << 1);
    pub const UNIFORM: Self = Self(1 << 2);
    pub const STORAGE: Self = Self(1 << 3);
    pub const INDIRECT: Self = Self(1 << 4);
    pub const COPY_SRC: Self = Self(1 << 5);
    pub const COPY_DST: Self = Self(1 << 6);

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

impl BitOr for BufferUsage {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Bit flags describing allowed texture usages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextureUsage(u32);

impl TextureUsage {
    pub const NONE: Self = Self(0);
    pub const SAMPLED: Self = Self(1 << 0);
    pub const STORAGE: Self = Self(1 << 1);
    pub const COLOR_ATTACHMENT: Self = Self(1 << 2);
    pub const DEPTH_STENCIL_ATTACHMENT: Self = Self(1 << 3);
    pub const COPY_SRC: Self = Self(1 << 4);
    pub const COPY_DST: Self = Self(1 << 5);
    pub const PRESENT: Self = Self(1 << 6);
    pub const INPUT_ATTACHMENT: Self = Self(1 << 7);
    /// Transient render attachment storage that is never loaded or stored and
    /// may live in lazily allocated/memoryless attachment memory.
    pub const TRANSIENT_ATTACHMENT: Self = Self(1 << 8);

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

impl BitOr for TextureUsage {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Texture dimensionality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureDimension {
    D1,
    D2,
    D3,
}

/// Common core texture formats (backend-agnostic subset).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureFormat {
    R8Unorm,
    Rgba8Unorm,
    Rgba8UnormSrgb,
    Bgra8Unorm,
    Bgra8UnormSrgb,
    R16Float,
    Rg16Float,
    Rgba16Float,
    R32Float,
    Rg32Float,
    Rgba32Float,
    R32Uint,
    D32Float,
    D24UnormS8Uint,
}

impl TextureFormat {
    pub const ALL: [Self; 14] = [
        Self::R8Unorm,
        Self::Rgba8Unorm,
        Self::Rgba8UnormSrgb,
        Self::Bgra8Unorm,
        Self::Bgra8UnormSrgb,
        Self::R16Float,
        Self::Rg16Float,
        Self::Rgba16Float,
        Self::R32Float,
        Self::Rg32Float,
        Self::Rgba32Float,
        Self::R32Uint,
        Self::D32Float,
        Self::D24UnormS8Uint,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn is_depth_stencil(self) -> bool {
        matches!(self, Self::D32Float | Self::D24UnormS8Uint)
    }

    pub const fn has_stencil(self) -> bool {
        matches!(self, Self::D24UnormS8Uint)
    }

    pub const fn is_uint(self) -> bool {
        matches!(self, Self::R32Uint)
    }

    pub const fn bytes_per_pixel(self) -> u32 {
        match self {
            Self::R8Unorm => 1,
            Self::R16Float => 2,
            Self::Rgba8Unorm
            | Self::Rgba8UnormSrgb
            | Self::Bgra8Unorm
            | Self::Bgra8UnormSrgb
            | Self::Rg16Float
            | Self::R32Float
            | Self::R32Uint
            | Self::D32Float
            | Self::D24UnormS8Uint => 4,
            Self::Rgba16Float | Self::Rg32Float => 8,
            Self::Rgba32Float => 16,
        }
    }
}

/// Bit flags for supported multisample counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SampleCounts(u8);

impl SampleCounts {
    pub const NONE: Self = Self(0);
    pub const ONE: Self = Self(1 << 0);
    pub const TWO: Self = Self(1 << 1);
    pub const FOUR: Self = Self(1 << 2);
    pub const EIGHT: Self = Self(1 << 3);
    pub const ALL: Self = Self(0x0F);

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn from_sample_count(sample_count: u8) -> Option<Self> {
        match sample_count {
            1 => Some(Self::ONE),
            2 => Some(Self::TWO),
            4 => Some(Self::FOUR),
            8 => Some(Self::EIGHT),
            _ => None,
        }
    }
}

impl BitOr for SampleCounts {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Semantic format capabilities relevant to resource creation and planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FormatFeatures {
    /// Multisample counts supported when used as a color or depth/stencil attachment.
    pub sample_counts: SampleCounts,
    pub sampled: bool,
    pub storage: bool,
    pub color_attachment: bool,
    pub depth_stencil_attachment: bool,
    pub input_attachment: bool,
    pub blended_color_attachment: bool,
    pub linear_filter: bool,
    pub transfer_src: bool,
    pub transfer_dst: bool,
}

impl FormatFeatures {
    pub const NONE: Self = Self {
        sample_counts: SampleCounts::NONE,
        sampled: false,
        storage: false,
        color_attachment: false,
        depth_stencil_attachment: false,
        input_attachment: false,
        blended_color_attachment: false,
        linear_filter: false,
        transfer_src: false,
        transfer_dst: false,
    };
}

/// Fixed per-format feature table stored in [`DeviceCaps`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatFeatureSet {
    features: [FormatFeatures; TextureFormat::ALL.len()],
}

impl FormatFeatureSet {
    pub const fn empty() -> Self {
        Self {
            features: [FormatFeatures::NONE; TextureFormat::ALL.len()],
        }
    }

    pub const fn get(&self, format: TextureFormat) -> FormatFeatures {
        self.features[format.index()]
    }

    pub fn set(&mut self, format: TextureFormat, features: FormatFeatures) {
        self.features[format.index()] = features;
    }

    const fn null_defaults() -> Self {
        let mut set = Self::empty();
        let mut index = 0;
        while index < TextureFormat::ALL.len() {
            let format = TextureFormat::ALL[index];
            let features = if format.is_depth_stencil() {
                FormatFeatures {
                    sample_counts: SampleCounts::ALL,
                    sampled: true,
                    storage: false,
                    color_attachment: false,
                    depth_stencil_attachment: true,
                    input_attachment: true,
                    blended_color_attachment: false,
                    linear_filter: true,
                    transfer_src: true,
                    transfer_dst: true,
                }
            } else {
                FormatFeatures {
                    sample_counts: SampleCounts::ALL,
                    sampled: true,
                    storage: true,
                    color_attachment: true,
                    depth_stencil_attachment: false,
                    input_attachment: true,
                    blended_color_attachment: true,
                    linear_filter: true,
                    transfer_src: true,
                    transfer_dst: true,
                }
            };
            set.features[index] = features;
            index += 1;
        }
        set
    }
}

/// Buffer creation description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferDesc {
    pub size: u64,
    pub usage: BufferUsage,
    pub memory: MemoryKind,
    pub initial_state: BufferState,
}

/// Texture creation description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextureDesc {
    pub dimension: TextureDimension,
    pub width: u32,
    pub height: u32,
    /// Depth for 3D textures, array layer count for 1D/2D textures.
    pub depth_or_layers: u32,
    pub mip_levels: u32,
    pub sample_count: u8,
    pub format: TextureFormat,
    pub usage: TextureUsage,
    pub memory: MemoryKind,
    pub initial_state: TextureState,
}

/// View dimensionality for a [`TextureDesc`] resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureViewType {
    D1,
    D2,
    D2Array,
    D3,
    Cube,
    CubeArray,
}

/// Aspect selected by a texture view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextureAspect {
    Color,
    Depth,
    Stencil,
    DepthStencil,
}

/// Texture view creation description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextureViewDesc {
    pub texture: crate::TextureHandle,
    pub view_type: TextureViewType,
    /// `None` keeps the texture format; a different format is only accepted
    /// when it has the same byte size and depth/stencil classification.
    pub format: Option<TextureFormat>,
    pub aspect: TextureAspect,
    pub base_mip_level: u32,
    pub mip_level_count: u32,
    pub base_array_layer: u32,
    pub array_layer_count: u32,
}

/// Load operation applied to an attachment when a render pass begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttachmentLoadOp {
    Load,
    Clear,
    DontCare,
}

/// Store operation applied to an attachment when a render pass ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttachmentStoreOp {
    Store,
    DontCare,
}

/// Color attachment format/topology and load/store description.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ColorAttachmentDesc {
    pub format: TextureFormat,
    pub sample_count: u8,
    pub load_op: AttachmentLoadOp,
    pub store_op: AttachmentStoreOp,
}

/// Input attachment format/topology description for single-subpass render passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InputAttachmentDesc {
    pub format: TextureFormat,
    pub sample_count: u8,
}

/// Semantics used when resolving a multisampled depth/stencil attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DepthStencilResolveMode {
    SampleZero,
    Average,
    Min,
    Max,
}

/// Bit set of supported [`DepthStencilResolveMode`] values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct DepthStencilResolveModeSet(u8);

impl DepthStencilResolveModeSet {
    pub const NONE: Self = Self(0);
    pub const SAMPLE_ZERO: Self = Self(1 << 0);
    pub const AVERAGE: Self = Self(1 << 1);
    pub const MIN: Self = Self(1 << 2);
    pub const MAX: Self = Self(1 << 3);
    pub const ALL: Self = Self(0x0F);

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn from_mode(mode: DepthStencilResolveMode) -> Self {
        match mode {
            DepthStencilResolveMode::SampleZero => Self::SAMPLE_ZERO,
            DepthStencilResolveMode::Average => Self::AVERAGE,
            DepthStencilResolveMode::Min => Self::MIN,
            DepthStencilResolveMode::Max => Self::MAX,
        }
    }

    pub const fn supports(self, mode: DepthStencilResolveMode) -> bool {
        self.contains(Self::from_mode(mode))
    }
}

impl BitOr for DepthStencilResolveModeSet {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Depth/stencil resolve capabilities reported by the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DepthStencilResolveCaps {
    pub depth_modes: DepthStencilResolveModeSet,
    pub stencil_modes: DepthStencilResolveModeSet,
    pub independent_resolve_none: bool,
    pub independent_resolve: bool,
}

impl DepthStencilResolveCaps {
    pub const NONE: Self = Self {
        depth_modes: DepthStencilResolveModeSet::NONE,
        stencil_modes: DepthStencilResolveModeSet::NONE,
        independent_resolve_none: false,
        independent_resolve: false,
    };
}

/// Depth/stencil attachment format/topology and load/store description.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DepthStencilAttachmentDesc {
    pub format: TextureFormat,
    pub sample_count: u8,
    pub load_op: AttachmentLoadOp,
    pub store_op: AttachmentStoreOp,
    pub stencil_load_op: Option<AttachmentLoadOp>,
    pub stencil_store_op: Option<AttachmentStoreOp>,
    /// Single-sampled resolve target format; `None` disables depth/stencil
    /// resolve for this attachment. When set, the resolve target is active in
    /// subpasses that both reference the depth/stencil attachment and enable
    /// `resolve_attachments`.
    pub resolve_format: Option<TextureFormat>,
    pub depth_resolve_mode: DepthStencilResolveMode,
    pub stencil_resolve_mode: DepthStencilResolveMode,
}

/// Endpoint of a render-pass subpass dependency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubpassDependencyEndpoint {
    External,
    Subpass(u32),
}

/// Region-scoped subpass dependency target attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubpassDependencyRegion {
    /// Index into the render pass attachment list: color attachments first,
    /// then optional depth/stencil, then input attachments.
    pub attachment: u32,
    pub aspect: TextureAspect,
}

/// Dependency between two subpasses (or an external producer/consumer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubpassDependencyDesc {
    pub src_subpass: SubpassDependencyEndpoint,
    pub dst_subpass: SubpassDependencyEndpoint,
    pub src_stage: PipelineStage,
    pub dst_stage: PipelineStage,
    pub src_access: AccessFlags,
    pub dst_access: AccessFlags,
    pub region: Option<SubpassDependencyRegion>,
}

/// Color resolve attachment paired with a multisampled color attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResolveAttachmentDesc {
    /// Index into [`RenderPassDesc::color_attachments`].
    pub color_attachment: u32,
    /// Single-sampled resolve target format; matches the color attachment format.
    pub format: TextureFormat,
}

/// Per-subpass attachment bindings referencing the render pass attachment lists.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubpassAttachmentBindings {
    /// Indices into [`RenderPassDesc::color_attachments`] used as color outputs
    /// by this subpass.
    pub color_attachments: Vec<u32>,
    /// Whether this subpass uses the render pass depth/stencil attachment.
    pub depth_stencil: bool,
    /// Unified attachment indices read as input by this subpass. Indices in
    /// `0..color_attachments.len()` refer to color attachments, including ones
    /// written by an earlier subpass; indices starting after the color and
    /// depth slots refer to standalone input attachments.
    pub input_attachments: Vec<u32>,
    /// Whether the declared resolve attachments for this subpass's color
    /// attachments are active in this subpass.
    pub resolve_attachments: bool,
    /// Unified attachment indices preserved across this subpass even though
    /// this subpass does not reference them directly.
    pub preserve_attachments: Vec<u32>,
}

/// Immutable render pass topology description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderPassDesc {
    pub color_attachments: Vec<ColorAttachmentDesc>,
    pub depth_stencil: Option<DepthStencilAttachmentDesc>,
    pub input_attachments: Vec<InputAttachmentDesc>,
    /// Resolve targets declared for multisampled color attachments.
    pub resolve_attachments: Vec<ResolveAttachmentDesc>,
    /// Number of subpasses; at least one.
    pub subpass_count: u32,
    pub subpass_dependencies: Vec<SubpassDependencyDesc>,
    /// Explicit per-subpass attachment bindings. When empty, every subpass uses
    /// all declared color/depth/input attachments and active resolve attachments
    /// (the shared-binding model).
    pub subpass_attachments: Vec<SubpassAttachmentBindings>,
}

impl RenderPassDesc {
    /// Effective attachment bindings for one subpass, expanding the shared
    /// legacy bindings when no explicit bindings are supplied.
    pub fn effective_subpass_bindings(&self, subpass: u32) -> Option<SubpassAttachmentBindings> {
        if subpass >= self.subpass_count {
            return None;
        }
        if let Some(bindings) = self.subpass_attachments.get(subpass as usize) {
            return Some(bindings.clone());
        }
        let color_count = self.color_attachments.len();
        let depth_count = usize::from(self.depth_stencil.is_some());
        Some(SubpassAttachmentBindings {
            color_attachments: (0..color_count as u32).collect(),
            depth_stencil: self.depth_stencil.is_some(),
            input_attachments: (0..self.input_attachments.len())
                .map(|index| (color_count + depth_count + index) as u32)
                .collect(),
            resolve_attachments: !self.resolve_attachments.is_empty()
                || self
                    .depth_stencil
                    .is_some_and(|depth| depth.resolve_format.is_some()),
            preserve_attachments: Vec::new(),
        })
    }
}

/// One framebuffer attachment slot binding a texture view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramebufferAttachment {
    pub view: crate::TextureViewHandle,
    pub resolve_view: Option<crate::TextureViewHandle>,
}

/// Framebuffer binding concrete views to a render pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramebufferDesc {
    pub render_pass: crate::RenderPassHandle,
    pub width: u32,
    pub height: u32,
    pub layers: u32,
    pub color_attachments: Vec<FramebufferAttachment>,
    pub depth_stencil: Option<FramebufferAttachment>,
    pub input_attachments: Vec<FramebufferAttachment>,
}

/// Integer rectangle used as a render area or viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rect2D {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Clear value for a color attachment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClearColorValue {
    Float([f32; 4]),
    Uint([u32; 4]),
    Sint([i32; 4]),
}

/// Clear value for a depth/stencil attachment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClearDepthStencilValue {
    pub depth: f32,
    pub stencil: u32,
}

/// Parameters for starting a render pass encoder on a command list.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderPassBeginInfo {
    pub framebuffer: crate::FramebufferHandle,
    pub render_area: Rect2D,
    pub clear_colors: Vec<ClearColorValue>,
    pub clear_depth_stencil: Option<ClearDepthStencilValue>,
}

/// Recorded buffer fill command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferFill {
    pub buffer: crate::BufferHandle,
    pub offset: u64,
    pub size: u64,
    pub data: u32,
}

/// Recorded render pass begin command.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderPassRecord {
    pub framebuffer: crate::FramebufferHandle,
    pub render_area: Rect2D,
    pub clear_colors: Vec<ClearColorValue>,
    pub clear_depth_stencil: Option<ClearDepthStencilValue>,
}

/// Index buffer element width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexFormat {
    Uint16,
    Uint32,
}

impl IndexFormat {
    pub const fn byte_size(self) -> u64 {
        match self {
            Self::Uint16 => 2,
            Self::Uint32 => 4,
        }
    }
}

/// Floating-point viewport transform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub min_depth: f32,
    pub max_depth: f32,
}

/// Draw command arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DrawCommand {
    Draw {
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    },
    DrawIndexed {
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        base_vertex: i32,
        first_instance: u32,
    },
}

/// Dispatch command arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DispatchCommand {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

/// GPU query type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueryType {
    Timestamp,
    Occlusion,
    PipelineStatistics,
}

/// Bit flags selecting counters captured by a pipeline statistics query pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PipelineStatisticFlags(u32);

impl PipelineStatisticFlags {
    pub const NONE: Self = Self(0);
    pub const INPUT_ASSEMBLY_VERTICES: Self = Self(1 << 0);
    pub const INPUT_ASSEMBLY_PRIMITIVES: Self = Self(1 << 1);
    pub const VERTEX_SHADER_INVOCATIONS: Self = Self(1 << 2);
    pub const GEOMETRY_SHADER_INVOCATIONS: Self = Self(1 << 3);
    pub const GEOMETRY_SHADER_PRIMITIVES: Self = Self(1 << 4);
    pub const CLIPPING_INVOCATIONS: Self = Self(1 << 5);
    pub const CLIPPING_PRIMITIVES: Self = Self(1 << 6);
    pub const FRAGMENT_SHADER_INVOCATIONS: Self = Self(1 << 7);
    pub const TESSELLATION_CONTROL_SHADER_PATCHES: Self = Self(1 << 8);
    pub const TESSELLATION_EVALUATION_SHADER_INVOCATIONS: Self = Self(1 << 9);
    pub const COMPUTE_SHADER_INVOCATIONS: Self = Self(1 << 10);
    pub const ALL: Self = Self((1 << 11) - 1);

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

    pub const fn count(self) -> u32 {
        self.0.count_ones()
    }
}

impl BitOr for PipelineStatisticFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Query pool creation description.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QueryPoolDesc {
    pub query_type: QueryType,
    pub count: u32,
    /// Counter selection required for [`QueryType::PipelineStatistics`];
    /// must be empty for other query types.
    pub pipeline_statistics: PipelineStatisticFlags,
}

impl Default for QueryPoolDesc {
    fn default() -> Self {
        Self {
            query_type: QueryType::Timestamp,
            count: 0,
            pipeline_statistics: PipelineStatisticFlags::NONE,
        }
    }
}

impl QueryPoolDesc {
    pub const fn new(query_type: QueryType, count: u32) -> Self {
        Self {
            query_type,
            count,
            pipeline_statistics: PipelineStatisticFlags::NONE,
        }
    }

    pub const fn with_pipeline_statistics(mut self, flags: PipelineStatisticFlags) -> Self {
        self.pipeline_statistics = flags;
        self
    }
}

/// Indirect draw argument class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndirectDrawKind {
    Draw,
    DrawIndexed,
}

/// Indirect draw command referencing argument data in a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IndirectDraw {
    pub kind: IndirectDrawKind,
    pub buffer: crate::BufferHandle,
    pub offset: u64,
}

/// Batched indirect draw command referencing `count` argument structs spaced
/// by `stride` bytes starting at `offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IndirectDrawBatch {
    pub kind: IndirectDrawKind,
    pub buffer: crate::BufferHandle,
    pub offset: u64,
    pub count: u32,
    pub stride: u32,
}

/// Indirect dispatch command referencing argument data in a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IndirectDispatch {
    pub buffer: crate::BufferHandle,
    pub offset: u64,
}

/// One pipeline, binding, or draw/dispatch command recorded into a list.
#[derive(Debug, Clone, PartialEq)]
pub enum RecordedCommand {
    BindGraphicsPipeline(crate::GraphicsPipelineHandle),
    BindComputePipeline(crate::ComputePipelineHandle),
    BindBindingSet {
        group: u32,
        set: crate::BindingSetHandle,
        dynamic_offsets: Vec<u32>,
    },
    PushConstants {
        stages: crate::ShaderStageFlags,
        offset: u32,
        data: Vec<u8>,
    },
    SetVertexBuffer {
        slot: u32,
        buffer: crate::BufferHandle,
        offset: u64,
    },
    SetIndexBuffer {
        buffer: crate::BufferHandle,
        offset: u64,
        format: IndexFormat,
    },
    SetViewport(Viewport),
    SetScissor(Rect2D),
    Draw(DrawCommand),
    DrawIndirect(IndirectDraw),
    DrawIndirectBatch(IndirectDrawBatch),
    Dispatch(DispatchCommand),
    DispatchIndirect(IndirectDispatch),
    WriteTimestamp {
        pool: crate::QueryPoolHandle,
        query: u32,
        stage: crate::sync::PipelineStage,
    },
    BeginQuery {
        pool: crate::QueryPoolHandle,
        query: u32,
    },
    EndQuery {
        pool: crate::QueryPoolHandle,
        query: u32,
    },
    BeginDebugLabel(String),
    InsertDebugLabel(String),
    EndDebugLabel,
    NextSubpass(u32),
}

/// Open encoder class for a command list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EncoderKind {
    RenderPass,
    Compute,
    Transfer,
}

/// Wait dependency on a fence value recorded in submission info.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FenceWait {
    pub fence: crate::FenceHandle,
    pub value: u64,
}

/// Fence value signal recorded in submission info.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FenceSignal {
    pub fence: crate::FenceHandle,
    pub value: u64,
}

/// Presentation synchronization requested for an acquired swapchain image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PresentationSubmit {
    pub swapchain: crate::SwapchainHandle,
    /// Wait for the swapchain's acquired image to become available before the
    /// submitted work executes.
    pub wait_for_acquire: bool,
    /// Signal that the acquired image is ready for presentation when the
    /// submitted work completes.
    pub signal_present_ready: bool,
}

/// Queue submission description with explicit wait and signal dependencies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitInfo {
    pub queue: crate::QueueHandle,
    pub command_lists: Vec<crate::CommandListHandle>,
    pub waits: Vec<FenceWait>,
    pub signal: Option<FenceSignal>,
    /// Optional swapchain presentation synchronization for this submission.
    pub presentation: Option<PresentationSubmit>,
}

/// Command pool description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandPoolDesc {
    pub queue: QueueKind,
    pub thread: u32,
    pub frame_slot: u32,
}

/// Recorded buffer-to-buffer copy command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferCopy {
    pub src: crate::BufferHandle,
    pub dst: crate::BufferHandle,
    pub offset: u64,
    pub size: u64,
}

/// Origin of a texel region inside a texture subresource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextureOrigin {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

impl TextureOrigin {
    pub const ZERO: Self = Self { x: 0, y: 0, z: 0 };

    pub const fn new(x: u32, y: u32, z: u32) -> Self {
        Self { x, y, z }
    }
}

/// Non-zero texel extent of a texture copy, clear, or resolve region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextureExtent {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
}

impl TextureExtent {
    pub const fn new(width: u32, height: u32, depth: u32) -> Self {
        Self {
            width,
            height,
            depth,
        }
    }
}

/// One mip/array-layer slice and texel region within a texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextureSubresourceRegion {
    pub texture: crate::TextureHandle,
    pub mip_level: u32,
    pub array_layer: u32,
    pub origin: TextureOrigin,
    pub extent: TextureExtent,
}

/// Descriptor for a buffer-to-texture or texture-to-buffer copy.
///
/// `bytes_per_row` is the buffer stride between adjacent texel rows and
/// `rows_per_image` is the stride in rows between depth slices. The last row
/// of each slice does not require trailing padding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BufferTextureCopy {
    pub buffer: crate::BufferHandle,
    pub buffer_offset: u64,
    pub bytes_per_row: u32,
    pub rows_per_image: u32,
    pub texture: TextureSubresourceRegion,
}

/// Descriptor for a region-to-region texture copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureCopy {
    pub src: TextureSubresourceRegion,
    pub dst: TextureSubresourceRegion,
}

/// Descriptor for resolving a multisampled texture subresource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureResolve {
    pub src: TextureSubresourceRegion,
    pub dst: TextureSubresourceRegion,
}

/// Value used to clear a texture region through a transfer command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TextureClearValue {
    Color(ClearColorValue),
    DepthStencil(ClearDepthStencilValue),
}

/// Descriptor for clearing a texture region.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextureClear {
    pub region: TextureSubresourceRegion,
    pub value: TextureClearValue,
}

/// Lifecycle state of a command list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandListState {
    Initial,
    Recording,
    Executable,
    Submitted,
}

/// Monotonic submission index returned by queue submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubmissionIndex(pub u64);

/// Queue support reported by a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueSupport {
    pub graphics: bool,
    pub compute: bool,
    pub transfer: bool,
    pub async_compute: bool,
}

impl QueueSupport {
    pub const fn supports(self, kind: QueueKind) -> bool {
        match kind {
            QueueKind::Graphics => self.graphics,
            QueueKind::Compute => self.compute,
            QueueKind::Transfer => self.transfer,
        }
    }
}

/// Semantic device limits used for validation and RenderGraph planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceLimits {
    pub max_buffer_size: u64,
    pub max_texture_2d_size: u32,
    pub max_texture_array_layers: u32,
    pub max_color_attachments: u32,
    pub max_bind_groups: u32,
    pub max_push_constant_bytes: u32,
    pub max_vertex_buffers: u32,
    pub max_compute_workgroup_size: [u32; 3],
    pub uniform_buffer_alignment: u32,
    pub min_storage_buffer_offset_alignment: u32,
}

/// Semantic device feature flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceFeatures {
    pub dynamic_rendering: bool,
    pub timeline_semaphores: bool,
    pub bindless: bool,
    pub mesh_shaders: bool,
    pub ray_tracing: bool,
    pub variable_rate_shading: bool,
    pub memoryless_attachments: bool,
    /// Multiple subpasses per render pass are supported.
    pub render_pass_subpasses: bool,
    /// Sampler max-anisotropy values above 1 are supported.
    pub sampler_anisotropy: bool,
    /// BC texture compression formats are supported by the device.
    pub texture_compression_bc: bool,
    /// Pipeline statistics query pools are supported.
    pub pipeline_statistics_queries: bool,
    /// Inline depth/stencil resolve in render passes is supported.
    pub depth_stencil_resolve: bool,
}

/// Presentation capability snapshot reported by the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentationCaps {
    pub mailbox: bool,
    pub immediate: bool,
    pub fifo_relaxed: bool,
    pub tearing: bool,
    pub hdr: bool,
    /// Present IDs can be attached to swapchain presentations.
    pub present_id: bool,
    /// Backend can wait for a specific present ID to complete.
    pub present_wait: bool,
    /// Backend supports presentation fences/per-present synchronization.
    pub present_fence: bool,
    pub min_image_count: u32,
    pub max_image_count: u32,
}

/// Descriptor-indexing bindless capacities per descriptor class. All fields
/// are zero when the device lacks bindless support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BindlessCaps {
    pub max_sampled_images: u32,
    pub max_samplers: u32,
    pub max_storage_images: u32,
    pub max_storage_buffers: u32,
    pub max_uniform_buffers: u32,
    pub max_combined_image_samplers: u32,
    pub max_input_attachments: u32,
}

impl BindlessCaps {
    pub const NONE: Self = Self {
        max_sampled_images: 0,
        max_samplers: 0,
        max_storage_images: 0,
        max_storage_buffers: 0,
        max_uniform_buffers: 0,
        max_combined_image_samplers: 0,
        max_input_attachments: 0,
    };

    /// Generous capacities for the validation/null backend.
    pub const NULL_DEFAULTS: Self = Self {
        max_sampled_images: 1024,
        max_samplers: 1024,
        max_storage_images: 1024,
        max_storage_buffers: 1024,
        max_uniform_buffers: 1024,
        max_combined_image_samplers: 1024,
        max_input_attachments: 1024,
    };

    pub fn capacity_for(&self, kind: crate::pipeline::BindingType) -> u32 {
        use crate::pipeline::BindingType;
        match kind {
            BindingType::UniformBuffer => self.max_uniform_buffers,
            BindingType::StorageBuffer => self.max_storage_buffers,
            BindingType::SampledTexture => self.max_sampled_images,
            BindingType::StorageTexture => self.max_storage_images,
            BindingType::Sampler => self.max_samplers,
            BindingType::CombinedImageSampler => self.max_combined_image_samplers,
            BindingType::InputAttachment => self.max_input_attachments,
        }
    }
}

/// Frozen semantic capability snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceCaps {
    pub queue_support: QueueSupport,
    pub limits: DeviceLimits,
    pub features: DeviceFeatures,
    pub bindless: BindlessCaps,
    pub presentation: PresentationCaps,
    /// Supported usages and sample counts per texture format.
    pub format_features: FormatFeatureSet,
    /// Supported depth/stencil resolve modes.
    pub depth_stencil_resolve: DepthStencilResolveCaps,
    /// GPU timestamp counter frequency in ticks per second. Zero means
    /// timestamp queries are unavailable.
    pub timestamp_frequency_hz: u64,
}

impl DeviceCaps {
    /// Conservative capabilities of the validation/null backend.
    pub const fn null() -> Self {
        Self {
            queue_support: QueueSupport {
                graphics: true,
                compute: true,
                transfer: true,
                async_compute: false,
            },
            limits: DeviceLimits {
                max_buffer_size: 256 * 1024 * 1024,
                max_texture_2d_size: 4096,
                max_texture_array_layers: 256,
                max_color_attachments: 4,
                max_bind_groups: 4,
                max_push_constant_bytes: 128,
                max_vertex_buffers: 8,
                max_compute_workgroup_size: [64, 64, 64],
                uniform_buffer_alignment: 256,
                min_storage_buffer_offset_alignment: 256,
            },
            features: DeviceFeatures {
                dynamic_rendering: false,
                timeline_semaphores: true,
                bindless: true,
                mesh_shaders: false,
                ray_tracing: false,
                variable_rate_shading: false,
                memoryless_attachments: true,
                render_pass_subpasses: true,
                sampler_anisotropy: true,
                texture_compression_bc: false,
                pipeline_statistics_queries: true,
                depth_stencil_resolve: true,
            },
            bindless: BindlessCaps::NULL_DEFAULTS,
            presentation: PresentationCaps {
                mailbox: false,
                immediate: false,
                fifo_relaxed: false,
                tearing: false,
                hdr: false,
                present_id: false,
                present_wait: false,
                present_fence: false,
                min_image_count: 2,
                max_image_count: 3,
            },
            format_features: FormatFeatureSet::null_defaults(),
            depth_stencil_resolve: DepthStencilResolveCaps {
                depth_modes: DepthStencilResolveModeSet::ALL,
                stencil_modes: DepthStencilResolveModeSet::ALL,
                independent_resolve_none: true,
                independent_resolve: true,
            },
            timestamp_frequency_hz: 1_000_000_000,
        }
    }
}

/// Instance creation description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceDesc {
    pub backend: BackendKind,
    /// Request native backend validation/debug layers when available.
    pub enable_validation: bool,
}

impl InstanceDesc {
    pub fn new(backend: BackendKind) -> Self {
        Self {
            backend,
            enable_validation: false,
        }
    }

    pub fn with_validation(mut self, enable_validation: bool) -> Self {
        self.enable_validation = enable_validation;
        self
    }
}

impl Default for InstanceDesc {
    fn default() -> Self {
        Self::new(BackendKind::Null)
    }
}

/// Capability and usage information for one device memory heap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryHeapInfo {
    /// Backend heap index.
    pub index: u32,
    /// Whether the heap resides in device-local memory.
    pub device_local: bool,
    /// Total heap capacity in bytes.
    pub size_bytes: u64,
    /// Backend-reported memory budget in bytes when budget queries are available.
    pub budget_bytes: Option<u64>,
    /// Backend-reported memory usage in bytes when budget queries are available.
    pub usage_bytes: Option<u64>,
}

/// Device memory allocation statistics and heap budget snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryInfo {
    /// Number of live backend allocations owned by the device.
    pub allocation_count: u64,
    /// Total bytes reserved by live backend allocations.
    pub allocated_bytes: u64,
    /// Bytes currently mapped into the host address space.
    pub mapped_bytes: u64,
    /// Per-heap capacity and optional budget/usage information.
    pub heaps: Vec<MemoryHeapInfo>,
}

/// Allocator-wide memory statistics reported by the native memory manager.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryStatistics {
    /// Number of native memory blocks reserved from the Vulkan heap.
    pub block_count: u32,
    /// Number of live allocation objects within native blocks.
    pub allocation_count: u32,
    /// Total bytes reserved by native memory blocks.
    pub block_bytes: u64,
    /// Total bytes occupied by live allocations inside native blocks.
    pub allocation_bytes: u64,
    /// Number of free ranges left between live allocations.
    pub unused_range_count: u32,
}

/// Per-heap allocator statistics together with budget and usage estimates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryHeapBudget {
    pub heap_index: u32,
    pub block_count: u32,
    pub allocation_count: u32,
    pub block_bytes: u64,
    pub allocation_bytes: u64,
    pub usage_bytes: u64,
    pub budget_bytes: u64,
}

/// Severity of a diagnostic emitted by a native RHI backend or validation layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RhiDiagnosticSeverity {
    Info,
    Warning,
    Error,
}

/// Backend or validation-layer diagnostic message drained through the RHI core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RhiDiagnostic {
    pub severity: RhiDiagnosticSeverity,
    pub message: String,
}

/// Device creation description.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceDesc {
    pub enable_validation: bool,
}

/// Adapter description reported by an instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterInfo {
    pub backend: BackendKind,
    pub name: String,
    pub device_type: DeviceType,
    pub vendor_id: u32,
    pub device_id: u32,
    /// Backend-reported driver version identifier, or 0 when unavailable.
    pub driver_version: u32,
    /// Backend-reported pipeline cache UUID, or all zeros when unavailable.
    pub pipeline_cache_uuid: [u8; 16],
    pub caps: DeviceCaps,
}
