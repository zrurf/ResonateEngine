//! RenderGraph logical resource/pass graph and deterministic plan compiler.
//!
//! The compiler builds resource-version dependencies (RAW/WAR/WAW) plus
//! explicit ordering edges, culls passes unreachable from marked outputs or
//! side-effect roots, topologically sorts with declaration-order tie-breaks,
//! and derives semantic access transitions and barrier requirements.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::ops::BitOr;

pub use resonate_rhi::{
    AttachmentLoadOp, AttachmentStoreOp, DepthStencilResolveMode, QueueKind, TextureFormat,
};
use thiserror::Error;

mod effect;
mod effect_expansion;
mod frame_data_storage;
mod frame_data_value;
mod producer;
pub use effect::{
    DeviceCapabilities, EffectDesc, EffectOutput, EffectRegistry, EffectSelectionError,
    EffectSelectionOptions, EffectSelectionPlan, EffectVariant, PortContract, QualityTier,
    SelectedEffect,
};
pub use effect_expansion::{
    BoundPort, EffectBuildContext, EffectExpansionError, EffectExpansionRegistry,
    EffectExpansionResult, EffectFallbackExpansion, EffectVariantBuilder, ProducerBuildContext,
    ProducerBuilder, VariantBuildOutput,
};
pub use frame_data_storage::{FrameDataError, FrameDataStorage};
pub use frame_data_value::{FrameDataKey, FrameDataValue};
pub use producer::{
    ProducerRegistry, ProducerRequest, ProducerResolutionError, ProducerResolutionPlan,
    ProducerSelectionOptions, ResolvedProducer, ResourceProducer,
};

/// Stable logical resource identifier assigned by [`RenderGraph::create_resource`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId(pub u32);

/// Stable pass identifier assigned by [`RenderGraph::add_pass`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PassId(pub u32);

/// Stable frame-shared data key identifier assigned by [`RenderGraph::create_frame_data`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrameDataId(pub u32);

/// Layout and fallback contract for one frame-shared data key.
///
/// Values are fixed-size POD/blittable payloads; GPU resource handles must not
/// be stored here and instead use resource contracts and pass ports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameDataDesc {
    /// Stable module-qualified key name.
    pub name: String,
    /// Stable qualified value type name.
    pub type_name: String,
    /// Layout/meaning version; changing size or semantics bumps this value.
    pub layout_version: u32,
    /// Payload size in bytes.
    pub size: u32,
    /// Required payload alignment; must be a power of two.
    pub align: u32,
    /// Optional keys may be left unproduced and receive zero-initialized storage.
    pub optional: bool,
    /// Optional default payload used when no producer writes the key.
    pub default_value: Option<Vec<u8>>,
}

impl FrameDataDesc {
    pub fn new(
        name: impl Into<String>,
        type_name: impl Into<String>,
        size: u32,
        align: u32,
    ) -> Self {
        Self {
            name: name.into(),
            type_name: type_name.into(),
            layout_version: 1,
            size,
            align,
            optional: false,
            default_value: None,
        }
    }

    pub fn with_layout_version(mut self, layout_version: u32) -> Self {
        self.layout_version = layout_version;
        self
    }

    pub fn for_value<T: FrameDataValue>(
        name: impl Into<String>,
        type_name: impl Into<String>,
    ) -> Self {
        let size =
            u32::try_from(std::mem::size_of::<T>()).expect("frame data value size must fit in u32");
        let align = u32::try_from(std::mem::align_of::<T>())
            .expect("frame data value alignment must fit in u32");
        Self::new(name, type_name, size, align)
    }

    pub fn with_default(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.default_value = Some(bytes.into());
        self
    }

    pub fn with_default_value<T: FrameDataValue>(mut self, value: &T) -> Self {
        self.default_value = Some(value.to_bytes().to_vec());
        self
    }

    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
}

/// Coarse resource class used by the logical graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    Buffer,
    UniformBuffer,
    StorageBuffer,
    IndirectArgs,
    IndirectCount,
    VisibilityBuffer,
    Texture2D,
    Texture2DArray,
    TextureCube,
    Texture3D,
    AccelerationStructure,
}

impl ResourceKind {
    pub const fn is_texture(self) -> bool {
        matches!(
            self,
            Self::Texture2D | Self::Texture2DArray | Self::TextureCube | Self::Texture3D
        )
    }

    pub const fn is_buffer(self) -> bool {
        matches!(
            self,
            Self::Buffer
                | Self::UniformBuffer
                | Self::StorageBuffer
                | Self::IndirectArgs
                | Self::IndirectCount
                | Self::VisibilityBuffer
        )
    }

    pub const fn is_acceleration_structure(self) -> bool {
        matches!(self, Self::AccelerationStructure)
    }
}

/// Resource lifetime class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceLifetime {
    Transient,
    Persistent,
    History,
    External,
}

/// Resource contract flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ResourceFlags(u32);

impl ResourceFlags {
    pub const NONE: Self = Self(0);
    /// Resource may share transient memory with non-overlapping lifetimes.
    pub const ALIASABLE: Self = Self(1 << 0);
    /// Initial contents may be discarded or cleared by the producer.
    pub const DISCARDABLE: Self = Self(1 << 1);
    /// Tile/local memory attachment on backends that support memoryless storage.
    pub const MEMORYLESS: Self = Self(1 << 2);
    /// Resource is intended for host readback.
    pub const READBACK: Self = Self(1 << 3);
    /// Resource stores indirect arguments or counts.
    pub const INDIRECT: Self = Self(1 << 4);
    /// Resource has an externally owned physical backing constraint.
    pub const EXTERNAL_BACKED: Self = Self(1 << 5);
    /// History resource initial contents are defined by a clear/init path.
    pub const HISTORY_INITIALIZED: Self = Self(1 << 6);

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

impl BitOr for ResourceFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Resolution-independent resource size expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SizeExpr {
    /// Size is supplied by the caller or another planning stage.
    Unspecified,
    /// Fixed byte size for buffers or acceleration structures.
    FixedBytes(u64),
    /// Fixed pixel/voxel extent for textures.
    FixedExtent { width: u32, height: u32, depth: u32 },
    /// Viewport extent multiplied by `numerator / denominator`.
    ViewportScale { numerator: u32, denominator: u32 },
    /// Extent derived from another texture resource by a rational scale.
    RelativeExtent {
        base: ResourceId,
        numerator: u32,
        denominator: u32,
    },
}

/// Concrete viewport extent used to evaluate size expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewportExtent {
    pub width: u32,
    pub height: u32,
}

/// Concrete texture extent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Extent {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
}

/// Resolved size of one resource in a resolution plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceSize {
    Unspecified,
    BufferBytes(u64),
    TextureExtent(Extent),
}

/// Resolution plan evaluating resource size expressions for one viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionPlan {
    viewport: ViewportExtent,
    resources: Vec<(ResourceId, ResourceSize)>,
    sample_counts: Vec<(ResourceId, u8)>,
    formats: Vec<(ResourceId, TextureFormat)>,
}

impl ResolutionPlan {
    pub fn viewport(&self) -> ViewportExtent {
        self.viewport
    }

    pub fn resources(&self) -> &[(ResourceId, ResourceSize)] {
        &self.resources
    }

    /// Resolved sample count per resource. Non-texture resources resolve to 1.
    pub fn sample_counts(&self) -> &[(ResourceId, u8)] {
        &self.sample_counts
    }

    pub fn resource_sample_count(&self, resource: ResourceId) -> Option<u8> {
        self.sample_counts
            .iter()
            .find(|(id, _)| *id == resource)
            .map(|(_, samples)| *samples)
    }

    /// Selected texture format per texture resource that declares at least one
    /// candidate format.
    pub fn formats(&self) -> &[(ResourceId, TextureFormat)] {
        &self.formats
    }

    pub fn resource_format(&self, resource: ResourceId) -> Option<TextureFormat> {
        self.formats
            .iter()
            .find(|(id, _)| *id == resource)
            .map(|(_, format)| *format)
    }

    pub fn resource_size(&self, resource: ResourceId) -> Option<ResourceSize> {
        self.resources
            .iter()
            .find(|(id, _)| *id == resource)
            .map(|(_, size)| *size)
    }

    pub fn texture_extent(&self, resource: ResourceId) -> Option<Extent> {
        match self.resource_size(resource)? {
            ResourceSize::TextureExtent(extent) => Some(extent),
            ResourceSize::Unspecified | ResourceSize::BufferBytes(_) => None,
        }
    }
}

/// Semantic synchronization state tracked by the barrier planner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceState {
    Undefined,
    SampledRead,
    UniformRead,
    StorageRead,
    StorageWrite,
    StorageReadWrite,
    ColorAttachment,
    DepthStencilRead,
    DepthStencilAttachment,
    InputAttachment,
    ResolveSource,
    ResolveTarget,
    CopySource,
    CopyTarget,
    Clear,
    VertexInput,
    IndexInput,
    IndirectArgument,
    AccelerationStructureRead,
    AccelerationStructureBuild,
    HostReadback,
    Present,
}

/// Semantic resource access declared by a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceAccess {
    SampledRead,
    UniformRead,
    StorageRead,
    StorageWrite,
    StorageReadWrite,
    ColorAttachmentWrite {
        load: AttachmentLoadOp,
        store: AttachmentStoreOp,
    },
    DepthStencilAttachmentWrite {
        load: AttachmentLoadOp,
        store: AttachmentStoreOp,
    },
    DepthStencilRead,
    InputAttachmentRead,
    ResolveSource,
    ResolveTarget,
    CopySource,
    CopyTarget,
    Clear,
    VertexRead,
    IndexRead,
    IndirectRead,
    AccelerationStructureRead,
    AccelerationStructureBuild,
    HostReadback,
    Present,
}

impl ResourceAccess {
    /// Whether this access reads resource contents.
    pub const fn reads(self) -> bool {
        !matches!(
            self,
            Self::StorageWrite
                | Self::ColorAttachmentWrite { .. }
                | Self::DepthStencilAttachmentWrite { .. }
                | Self::ResolveTarget
                | Self::CopyTarget
                | Self::Clear
                | Self::AccelerationStructureBuild
        )
    }

    /// Whether this access modifies resource contents.
    pub const fn writes(self) -> bool {
        matches!(
            self,
            Self::StorageWrite
                | Self::StorageReadWrite
                | Self::ColorAttachmentWrite { .. }
                | Self::DepthStencilAttachmentWrite { .. }
                | Self::ResolveTarget
                | Self::CopyTarget
                | Self::Clear
                | Self::AccelerationStructureBuild
        )
    }

    /// Semantic state reached after this access completes.
    pub const fn state(self) -> ResourceState {
        match self {
            Self::SampledRead => ResourceState::SampledRead,
            Self::UniformRead => ResourceState::UniformRead,
            Self::StorageRead => ResourceState::StorageRead,
            Self::StorageWrite => ResourceState::StorageWrite,
            Self::StorageReadWrite => ResourceState::StorageReadWrite,
            Self::ColorAttachmentWrite { .. } => ResourceState::ColorAttachment,
            Self::DepthStencilAttachmentWrite { .. } => ResourceState::DepthStencilAttachment,
            Self::DepthStencilRead => ResourceState::DepthStencilRead,
            Self::InputAttachmentRead => ResourceState::InputAttachment,
            Self::ResolveSource => ResourceState::ResolveSource,
            Self::ResolveTarget => ResourceState::ResolveTarget,
            Self::CopySource => ResourceState::CopySource,
            Self::CopyTarget => ResourceState::CopyTarget,
            Self::Clear => ResourceState::Clear,
            Self::VertexRead => ResourceState::VertexInput,
            Self::IndexRead => ResourceState::IndexInput,
            Self::IndirectRead => ResourceState::IndirectArgument,
            Self::AccelerationStructureRead => ResourceState::AccelerationStructureRead,
            Self::AccelerationStructureBuild => ResourceState::AccelerationStructureBuild,
            Self::HostReadback => ResourceState::HostReadback,
            Self::Present => ResourceState::Present,
        }
    }

    pub const fn load_op(self) -> Option<AttachmentLoadOp> {
        match self {
            Self::ColorAttachmentWrite { load, .. }
            | Self::DepthStencilAttachmentWrite { load, .. } => Some(load),
            _ => None,
        }
    }

    pub const fn store_op(self) -> Option<AttachmentStoreOp> {
        match self {
            Self::ColorAttachmentWrite { store, .. }
            | Self::DepthStencilAttachmentWrite { store, .. } => Some(store),
            _ => None,
        }
    }

    pub const fn is_attachment(self) -> bool {
        matches!(
            self,
            Self::ColorAttachmentWrite { .. }
                | Self::DepthStencilAttachmentWrite { .. }
                | Self::DepthStencilRead
                | Self::InputAttachmentRead
        )
    }

    pub const fn is_storage(self) -> bool {
        matches!(
            self,
            Self::StorageRead | Self::StorageWrite | Self::StorageReadWrite
        )
    }
}

/// Logical resource contract declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceDesc {
    pub name: String,
    pub kind: ResourceKind,
    pub lifetime: ResourceLifetime,
    pub size: SizeExpr,
    /// Preferred texture formats in priority order; empty means unconstrained.
    /// `TextureFormat` only applies to texture resources.
    pub formats: Vec<TextureFormat>,
    /// Allowed sample counts; empty means the default single-sample contract.
    pub sample_counts: Vec<u8>,
    pub flags: ResourceFlags,
    pub initial_state: ResourceState,
    pub owner: Option<String>,
    pub version: u64,
}

impl ResourceDesc {
    pub fn new(name: impl Into<String>, kind: ResourceKind, lifetime: ResourceLifetime) -> Self {
        let flags = match lifetime {
            ResourceLifetime::Transient => ResourceFlags::ALIASABLE | ResourceFlags::DISCARDABLE,
            ResourceLifetime::Persistent
            | ResourceLifetime::History
            | ResourceLifetime::External => ResourceFlags::NONE,
        };
        Self {
            name: name.into(),
            kind,
            lifetime,
            size: SizeExpr::Unspecified,
            formats: Vec::new(),
            sample_counts: Vec::new(),
            flags,
            initial_state: ResourceState::Undefined,
            owner: None,
            version: 1,
        }
    }

    pub fn with_size(mut self, size: SizeExpr) -> Self {
        self.size = size;
        self
    }

    pub fn with_formats(mut self, formats: impl IntoIterator<Item = TextureFormat>) -> Self {
        self.formats = formats.into_iter().collect();
        self
    }

    pub fn with_sample_counts(mut self, sample_counts: impl IntoIterator<Item = u8>) -> Self {
        self.sample_counts = sample_counts.into_iter().collect();
        self
    }

    pub fn with_flags(mut self, flags: ResourceFlags) -> Self {
        self.flags = flags;
        self
    }

    pub fn with_initial_state(mut self, initial_state: ResourceState) -> Self {
        self.initial_state = initial_state;
        self
    }

    pub fn with_owner(mut self, owner: impl Into<String>) -> Self {
        self.owner = Some(owner.into());
        self
    }

    pub fn with_version(mut self, version: u64) -> Self {
        self.version = version;
        self
    }
}

/// Pass execution class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PassKind {
    Graphics,
    Compute,
    Transfer,
}

/// Requested queue class for a pass before device capability resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueuePreference {
    /// Run on the primary graphics queue (the default for every pass kind).
    Graphics,
    /// Request a dedicated compute queue.
    Compute,
    /// Request a dedicated transfer queue.
    Transfer,
    /// Compute pass that may overlap graphics work on an async compute queue.
    AsyncCompute,
}

/// Device queue capabilities and tile budget used to compile a plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphCompileOptions {
    pub supports_async_compute: bool,
    pub supports_compute_queue: bool,
    pub supports_transfer_queue: bool,
    /// Maximum combined color attachment storage bits per pixel in one render pass group.
    pub color_attachment_budget_bits: u32,
    /// Maximum number of color attachment slots a single render pass group may use.
    pub max_color_attachments: u32,
    /// Maximum number of subpasses a single render pass group may contain.
    /// Backends without multi-subpass render passes use `1` so every pass gets
    /// its own single-subpass render pass.
    pub max_subpasses_per_render_pass: u32,
}

impl Default for GraphCompileOptions {
    fn default() -> Self {
        Self {
            supports_async_compute: false,
            supports_compute_queue: true,
            supports_transfer_queue: true,
            color_attachment_budget_bits: 128,
            max_color_attachments: u32::MAX,
            max_subpasses_per_render_pass: u32::MAX,
        }
    }
}

impl GraphCompileOptions {
    /// Derive compile options from the frozen device capability snapshot.
    pub fn from_device_caps(caps: &resonate_rhi::DeviceCaps) -> Self {
        Self {
            supports_async_compute: caps.queue_support.async_compute,
            supports_compute_queue: caps.queue_support.compute,
            supports_transfer_queue: caps.queue_support.transfer,
            max_color_attachments: caps.limits.max_color_attachments.max(1),
            max_subpasses_per_render_pass: if caps.features.render_pass_subpasses {
                u32::MAX
            } else {
                1
            },
            ..Self::default()
        }
    }
}

/// Whether a graphics pass may be merged with adjacent graphics passes into one render pass group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PassMergePolicy {
    Allow,
    Never,
}

/// Logical render pass group: consecutive graphics passes that may execute in one render pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderPassGroup {
    pub index: u32,
    pub passes: Vec<PassId>,
    pub attachments: Vec<ResourceId>,
}

#[derive(Default)]
struct RenderPassGroupBuilder {
    passes: Vec<PassId>,
    attachments: BTreeMap<ResourceId, AttachmentRole>,
    resolve_targets: BTreeSet<ResourceId>,
    mergeable: bool,
}

/// Lowered load/store plan for one attachment of a render pass group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderPassAttachmentLowering {
    pub resource: ResourceId,
    pub role: AttachmentRole,
    pub load_op: AttachmentLoadOp,
    pub store_op: AttachmentStoreOp,
    pub first_pass: PassId,
    pub last_pass: PassId,
    pub read_only: bool,
    /// Resolve target paired with this attachment when the group performs an
    /// inline resolve.
    pub resolve_target: Option<ResourceId>,
    pub depth_resolve_mode: DepthStencilResolveMode,
    pub stencil_resolve_mode: DepthStencilResolveMode,
    /// True when the transient attachment is produced and consumed only inside
    /// this group and can use memoryless/lazy attachment storage on capable backends.
    pub memoryless_candidate: bool,
}

/// Region-scoped dependency between two subpasses in one render pass group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RenderPassSubpassDependency {
    pub from_subpass: u32,
    pub to_subpass: u32,
    pub resource: ResourceId,
    pub kind: DependencyReason,
    pub region_scoped: bool,
    pub src_role: AttachmentRole,
    pub dst_role: AttachmentRole,
}

/// One subpass (one pass) inside a lowered render pass group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderPassSubpassPlan {
    pub index: u32,
    pub pass: PassId,
    pub dependencies_before: Vec<RenderPassSubpassDependency>,
    /// Attachments written as color by this subpass, in render pass attachment order.
    pub color_attachments: Vec<ResourceId>,
    /// Attachments read as input by this subpass, in render pass attachment order.
    pub input_attachments: Vec<ResourceId>,
    /// Depth/stencil attachment used by this subpass.
    pub depth_stencil: Option<ResourceId>,
    /// Resolve targets activated in this subpass, in declaration order.
    pub resolve_attachments: Vec<ResourceId>,
    /// Attachments used by earlier and later subpasses but not this one,
    /// preserved across this subpass in render pass attachment order.
    pub preserve_attachments: Vec<ResourceId>,
}

/// Backend-agnostic lowering metadata for one render pass group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderPassGroupLowering {
    pub group_index: u32,
    pub attachments: Vec<RenderPassAttachmentLowering>,
    pub subpasses: Vec<RenderPassSubpassPlan>,
}

/// One command-stream item assigned to a queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueWorkItem {
    RenderPass {
        group_index: u32,
        passes: Vec<PassId>,
    },
    StandalonePass(PassId),
}

/// Timeline-style wait required before a pass on its queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QueueWaitPlan {
    pub before_pass: PassId,
    pub from_pass: PassId,
    pub from_queue: QueueKind,
    pub value: u64,
    pub reason: DependencyReason,
}

/// Timeline-style signal emitted after a pass for cross-queue consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QueueSignalPlan {
    pub after_pass: PassId,
    pub value: u64,
}

/// Backend-agnostic work stream for one queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueSubmissionPlan {
    pub queue: QueueKind,
    pub items: Vec<QueueWorkItem>,
    pub waits: Vec<QueueWaitPlan>,
    pub signals: Vec<QueueSignalPlan>,
}

/// Resolved queue assignment for one scheduled pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PassQueueAssignment {
    pub pass: PassId,
    pub requested: QueuePreference,
    pub queue: QueueKind,
    pub fallback_applied: bool,
}

/// Cross-queue dependency that requires signal/wait synchronization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QueueSynchronization {
    pub from_pass: PassId,
    pub from_queue: QueueKind,
    pub to_pass: PassId,
    pub to_queue: QueueKind,
    pub reason: DependencyReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccessSpec {
    Default,
    Explicit(ResourceAccess),
}

/// Logical pass declaration referencing resources by id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassDesc {
    pub name: String,
    pub kind: PassKind,
    pub queue_preference: QueuePreference,
    pub merge_policy: PassMergePolicy,
    pub reads: Vec<ResourceId>,
    pub writes: Vec<ResourceId>,
    pub produces_frame_data: Vec<FrameDataId>,
    pub consumes_frame_data: Vec<FrameDataId>,
    pub side_effect: bool,
    pub depth_resolve_mode: DepthStencilResolveMode,
    pub stencil_resolve_mode: DepthStencilResolveMode,
    read_accesses: Vec<AccessSpec>,
    write_accesses: Vec<AccessSpec>,
}

impl PassDesc {
    pub fn new(name: impl Into<String>, kind: PassKind) -> Self {
        Self {
            name: name.into(),
            kind,
            queue_preference: QueuePreference::Graphics,
            merge_policy: PassMergePolicy::Allow,
            reads: Vec::new(),
            writes: Vec::new(),
            produces_frame_data: Vec::new(),
            consumes_frame_data: Vec::new(),
            side_effect: false,
            depth_resolve_mode: DepthStencilResolveMode::SampleZero,
            stencil_resolve_mode: DepthStencilResolveMode::SampleZero,
            read_accesses: Vec::new(),
            write_accesses: Vec::new(),
        }
    }

    /// Select the resolve modes used when this pass resolves a depth/stencil
    /// attachment through a `ResolveSource`/`ResolveTarget` pair.
    pub fn with_depth_resolve_modes(
        mut self,
        depth: DepthStencilResolveMode,
        stencil: DepthStencilResolveMode,
    ) -> Self {
        self.depth_resolve_mode = depth;
        self.stencil_resolve_mode = stencil;
        self
    }

    pub fn produce_frame_data(mut self, key: impl Into<FrameDataId>) -> Self {
        self.produces_frame_data.push(key.into());
        self
    }

    pub fn consume_frame_data(mut self, key: impl Into<FrameDataId>) -> Self {
        self.consumes_frame_data.push(key.into());
        self
    }

    pub fn read(mut self, resource: ResourceId) -> Self {
        self.reads.push(resource);
        self.read_accesses.push(AccessSpec::Default);
        self
    }

    pub fn read_with(mut self, resource: ResourceId, access: ResourceAccess) -> Self {
        self.reads.push(resource);
        self.read_accesses.push(AccessSpec::Explicit(access));
        self
    }

    pub fn write(mut self, resource: ResourceId) -> Self {
        self.writes.push(resource);
        self.write_accesses.push(AccessSpec::Default);
        self
    }

    pub fn write_with(mut self, resource: ResourceId, access: ResourceAccess) -> Self {
        self.writes.push(resource);
        self.write_accesses.push(AccessSpec::Explicit(access));
        self
    }

    pub fn with_queue_preference(mut self, preference: QueuePreference) -> Self {
        self.queue_preference = preference;
        self
    }

    pub fn with_merge_policy(mut self, policy: PassMergePolicy) -> Self {
        self.merge_policy = policy;
        self
    }

    pub fn never_merge(self) -> Self {
        self.with_merge_policy(PassMergePolicy::Never)
    }

    pub fn side_effect(mut self) -> Self {
        self.side_effect = true;
        self
    }

    /// Resolved read access for `resource`, if this pass reads it.
    pub fn read_access(&self, resource: ResourceId) -> Option<ResourceAccess> {
        self.reads
            .iter()
            .position(|candidate| *candidate == resource)
            .and_then(|index| match self.read_accesses[index] {
                AccessSpec::Default => None,
                AccessSpec::Explicit(access) => Some(access),
            })
    }

    /// Resolved write access for `resource`, if this pass writes it.
    pub fn write_access(&self, resource: ResourceId) -> Option<ResourceAccess> {
        self.writes
            .iter()
            .position(|candidate| *candidate == resource)
            .and_then(|index| match self.write_accesses[index] {
                AccessSpec::Default => None,
                AccessSpec::Explicit(access) => Some(access),
            })
    }
}

/// Reason for an ordering dependency between two passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DependencyReason {
    ReadAfterWrite { resource: ResourceId },
    WriteAfterRead { resource: ResourceId },
    WriteAfterWrite { resource: ResourceId },
    FrameData { key: FrameDataId },
    Explicit,
}

/// Directed dependency edge: `from` must run before `to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DependencyEdge {
    pub from: PassId,
    pub to: PassId,
    pub reason: DependencyReason,
}

/// Per-resource usage summary in a compiled plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceUsage {
    pub resource: ResourceId,
    pub first_pass: Option<PassId>,
    pub last_pass: Option<PassId>,
    pub read_count: u32,
    pub write_count: u32,
}

/// Resolved access declaration retained in an execution plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassAccess {
    pub pass: PassId,
    pub resource: ResourceId,
    pub access: ResourceAccess,
    pub is_write: bool,
}

/// Why the planner inserted a barrier before a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BarrierReason {
    InitialTransition,
    ReadAfterWrite,
    WriteAfterRead,
    WriteAfterWrite,
    StateTransition,
}

/// Semantic barrier required before `before_pass` executes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceBarrier {
    pub before_pass: PassId,
    pub resource: ResourceId,
    pub before: ResourceState,
    pub after: ResourceState,
    pub reason: BarrierReason,
}

/// Inclusive resource lifetime range in topological execution order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLifetimeRange {
    pub resource: ResourceId,
    pub first_pass: PassId,
    pub last_pass: PassId,
    pub first_index: usize,
    pub last_index: usize,
}

impl ResourceLifetimeRange {
    pub fn overlaps(&self, other: &Self) -> bool {
        self.first_index <= other.last_index && other.first_index <= self.last_index
    }
}

/// One transient physical memory slot and its non-overlapping resource chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasSlot {
    pub index: u32,
    pub resources: Vec<ResourceId>,
}

/// Handoff barrier required when two aliased resources share one physical slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AliasBarrier {
    pub before_pass: PassId,
    pub slot: u32,
    pub previous: ResourceId,
    pub next: ResourceId,
}

/// Planned layout and producer/consumer binds for one frame-shared data key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameDataSlot {
    pub key: FrameDataId,
    pub name: String,
    pub type_name: String,
    pub layout_version: u32,
    /// Aligned byte offset in the plan-owned frame data storage.
    pub offset: u64,
    pub size: u32,
    pub align: u32,
    pub producer: Option<PassId>,
    pub consumers: Vec<PassId>,
    /// True when no producer is present and the slot uses its fallback default.
    pub uses_default: bool,
    pub default_value: Option<Vec<u8>>,
}

/// Compiled frame-shared data layout.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrameDataPlan {
    slots: Vec<FrameDataSlot>,
    buffer_size: u64,
    prepare_order: Vec<PassId>,
}

impl FrameDataPlan {
    pub fn slots(&self) -> &[FrameDataSlot] {
        &self.slots
    }

    pub fn slot(&self, key: FrameDataId) -> Option<&FrameDataSlot> {
        self.slots.iter().find(|slot| slot.key == key)
    }

    pub fn buffer_size(&self) -> u64 {
        self.buffer_size
    }

    pub fn prepare_passes(&self) -> &[PassId] {
        &self.prepare_order
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// Errors from graph construction and compilation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GraphError {
    #[error("duplicate resource name '{0}'")]
    DuplicateResourceName(String),
    #[error("duplicate pass name '{0}'")]
    DuplicatePassName(String),
    #[error("invalid resource description: {0}")]
    InvalidResource(String),
    #[error("invalid resource contract for {resource:?}: {message}")]
    InvalidContract {
        resource: ResourceId,
        message: String,
    },
    #[error("invalid pass description: {0}")]
    InvalidPass(String),
    #[error("invalid resolve on pass {pass:?}: {message}")]
    InvalidResolve { pass: PassId, message: String },
    #[error("invalid access on pass {pass:?} for resource {resource:?}: {message}")]
    InvalidAccess {
        pass: PassId,
        resource: ResourceId,
        message: String,
    },
    #[error("unknown resource {0:?}")]
    UnknownResource(ResourceId),
    #[error("unknown pass {0:?}")]
    UnknownPass(PassId),
    #[error("pass {pass:?} reads resource {resource:?} without a producer")]
    MissingProducer { pass: PassId, resource: ResourceId },
    #[error("output resource {0:?} has no producer pass")]
    MissingOutputProducer(ResourceId),
    #[error("dependency cycle among passes {0:?}")]
    DependencyCycle(Vec<PassId>),
    #[error("invalid resolution: {0}")]
    InvalidResolution(String),
    #[error("invalid frame data description: {0}")]
    InvalidFrameData(String),
    #[error("unknown frame data key {0:?}")]
    UnknownFrameData(FrameDataId),
    #[error("frame data key {key:?} is produced by both {first:?} and {second:?}")]
    DuplicateFrameDataProducer {
        key: FrameDataId,
        first: PassId,
        second: PassId,
    },
    #[error("pass {pass:?} consumes frame data key {key:?} without a producer or default")]
    MissingFrameDataProducer { pass: PassId, key: FrameDataId },
    #[error("invalid frame data layout: {0}")]
    InvalidFrameDataLayout(String),
}

/// Compiled immutable execution plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionPlan {
    passes: Vec<PassId>,
    resources: Vec<ResourceId>,
    dependencies: Vec<DependencyEdge>,
    usages: Vec<ResourceUsage>,
    accesses: Vec<PassAccess>,
    barriers: Vec<ResourceBarrier>,
    lifetimes: Vec<ResourceLifetimeRange>,
    alias_slots: Vec<AliasSlot>,
    alias_barriers: Vec<AliasBarrier>,
    queue_assignments: Vec<PassQueueAssignment>,
    queue_syncs: Vec<QueueSynchronization>,
    render_pass_groups: Vec<RenderPassGroup>,
    render_pass_group_lowerings: Vec<RenderPassGroupLowering>,
    queue_submissions: Vec<QueueSubmissionPlan>,
    frame_data: FrameDataPlan,
}

impl ExecutionPlan {
    /// Ordered passes to execute.
    pub fn passes(&self) -> &[PassId] {
        &self.passes
    }

    /// Resources referenced by the retained passes.
    pub fn resources(&self) -> &[ResourceId] {
        &self.resources
    }

    /// Retained dependency edges.
    pub fn dependencies(&self) -> &[DependencyEdge] {
        &self.dependencies
    }

    pub fn usage(&self, resource: ResourceId) -> Option<&ResourceUsage> {
        self.usages.iter().find(|usage| usage.resource == resource)
    }

    pub fn pass_position(&self, pass: PassId) -> Option<usize> {
        self.passes.iter().position(|candidate| *candidate == pass)
    }

    /// Resolved semantic accesses in pass execution order.
    pub fn accesses(&self) -> &[PassAccess] {
        &self.accesses
    }

    /// Resolved semantic accesses for a single pass.
    pub fn accesses_for(&self, pass: PassId) -> impl Iterator<Item = &PassAccess> + '_ {
        self.accesses.iter().filter(move |entry| entry.pass == pass)
    }

    /// Planned semantic barriers in pass execution order.
    pub fn barriers(&self) -> &[ResourceBarrier] {
        &self.barriers
    }

    /// Planned barriers applied before a single pass.
    pub fn barriers_before(&self, pass: PassId) -> impl Iterator<Item = &ResourceBarrier> + '_ {
        self.barriers
            .iter()
            .filter(move |barrier| barrier.before_pass == pass)
    }

    /// Lifetime ranges for resources referenced by retained passes.
    pub fn lifetimes(&self) -> &[ResourceLifetimeRange] {
        &self.lifetimes
    }

    pub fn lifetime(&self, resource: ResourceId) -> Option<&ResourceLifetimeRange> {
        self.lifetimes
            .iter()
            .find(|lifetime| lifetime.resource == resource)
    }

    /// Planned transient alias slots and their resource chains.
    pub fn alias_slots(&self) -> &[AliasSlot] {
        &self.alias_slots
    }

    pub fn alias_slot_of(&self, resource: ResourceId) -> Option<u32> {
        self.alias_slots
            .iter()
            .find(|slot| slot.resources.contains(&resource))
            .map(|slot| slot.index)
    }

    /// Alias handoff barriers in deterministic execution order.
    pub fn alias_barriers(&self) -> &[AliasBarrier] {
        &self.alias_barriers
    }

    pub fn alias_barriers_before(&self, pass: PassId) -> impl Iterator<Item = &AliasBarrier> + '_ {
        self.alias_barriers
            .iter()
            .filter(move |barrier| barrier.before_pass == pass)
    }

    /// Resolved queue assignments in execution order.
    pub fn queue_assignments(&self) -> &[PassQueueAssignment] {
        &self.queue_assignments
    }

    pub fn pass_queue_assignment(&self, pass: PassId) -> Option<&PassQueueAssignment> {
        self.queue_assignments
            .iter()
            .find(|assignment| assignment.pass == pass)
    }

    pub fn pass_queue(&self, pass: PassId) -> Option<QueueKind> {
        self.pass_queue_assignment(pass)
            .map(|assignment| assignment.queue)
    }

    /// Cross-queue dependencies requiring signal/wait synchronization.
    pub fn queue_synchronizations(&self) -> &[QueueSynchronization] {
        &self.queue_syncs
    }

    /// Logical render pass groups covering graphics passes in execution order.
    pub fn render_pass_groups(&self) -> &[RenderPassGroup] {
        &self.render_pass_groups
    }

    pub fn render_pass_group(&self, index: u32) -> Option<&RenderPassGroup> {
        self.render_pass_groups
            .iter()
            .find(|group| group.index == index)
    }

    pub fn render_pass_group_of(&self, pass: PassId) -> Option<u32> {
        self.render_pass_groups
            .iter()
            .find(|group| group.passes.contains(&pass))
            .map(|group| group.index)
    }

    /// Lowered attachment load/store metadata for every render pass group.
    pub fn render_pass_group_lowerings(&self) -> &[RenderPassGroupLowering] {
        &self.render_pass_group_lowerings
    }

    pub fn render_pass_group_lowering(&self, index: u32) -> Option<&RenderPassGroupLowering> {
        self.render_pass_group_lowerings
            .iter()
            .find(|lowering| lowering.group_index == index)
    }

    /// Lowered per-queue work streams with render pass groups and cross-queue sync values.
    pub fn queue_submissions(&self) -> &[QueueSubmissionPlan] {
        &self.queue_submissions
    }

    pub fn queue_submission(&self, queue: QueueKind) -> Option<&QueueSubmissionPlan> {
        self.queue_submissions
            .iter()
            .find(|submission| submission.queue == queue)
    }

    /// Compiled frame-shared data layout, producer order, and consumers.
    pub fn frame_data(&self) -> &FrameDataPlan {
        &self.frame_data
    }
}

/// Mutable logical render graph builder.
#[derive(Debug, Clone, Default)]
pub struct RenderGraph {
    resources: Vec<ResourceDesc>,
    resource_by_name: BTreeMap<String, ResourceId>,
    frame_data: Vec<FrameDataDesc>,
    frame_data_by_name: BTreeMap<String, FrameDataId>,
    passes: Vec<PassDesc>,
    pass_by_name: BTreeMap<String, PassId>,
    explicit_edges: Vec<(PassId, PassId)>,
    outputs: BTreeSet<ResourceId>,
}

impl RenderGraph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create_resource(&mut self, desc: ResourceDesc) -> Result<ResourceId, GraphError> {
        if desc.name.trim().is_empty() {
            return Err(GraphError::InvalidResource(
                "resource name must not be empty".to_string(),
            ));
        }
        if self.resource_by_name.contains_key(&desc.name) {
            return Err(GraphError::DuplicateResourceName(desc.name));
        }
        let id = ResourceId(self.resources.len() as u32);
        self.validate_resource_contract(id, &desc)?;
        self.resource_by_name.insert(desc.name.clone(), id);
        self.resources.push(desc);
        Ok(id)
    }

    pub fn resource(&self, id: ResourceId) -> Option<&ResourceDesc> {
        self.resources.get(id.0 as usize)
    }

    pub fn resource_id(&self, name: &str) -> Option<ResourceId> {
        self.resource_by_name.get(name).copied()
    }

    pub fn create_frame_data(&mut self, desc: FrameDataDesc) -> Result<FrameDataId, GraphError> {
        let invalid = |message: String| GraphError::InvalidFrameData(message);
        if desc.name.trim().is_empty() {
            return Err(invalid("name must not be empty".to_string()));
        }
        if self.frame_data_by_name.contains_key(&desc.name) {
            return Err(invalid(format!(
                "duplicate frame data name '{}'",
                desc.name
            )));
        }
        if desc.type_name.trim().is_empty() {
            return Err(invalid(format!(
                "frame data '{}' type_name must not be empty",
                desc.name
            )));
        }
        if desc.layout_version == 0 {
            return Err(invalid(format!(
                "frame data '{}' layout_version must be at least 1",
                desc.name
            )));
        }
        if desc.size == 0 {
            return Err(invalid(format!(
                "frame data '{}' size must be greater than zero",
                desc.name
            )));
        }
        if desc.align == 0 || !desc.align.is_power_of_two() {
            return Err(invalid(format!(
                "frame data '{}' align {} must be a non-zero power of two",
                desc.name, desc.align
            )));
        }
        if let Some(default) = &desc.default_value
            && default.len() != desc.size as usize
        {
            return Err(invalid(format!(
                "frame data '{}' default value length {} does not match size {}",
                desc.name,
                default.len(),
                desc.size
            )));
        }
        let id = FrameDataId(self.frame_data.len() as u32);
        self.frame_data_by_name.insert(desc.name.clone(), id);
        self.frame_data.push(desc);
        Ok(id)
    }

    /// Register a typed frame-shared data key using the value's size and alignment.
    pub fn create_frame_data_typed<T: FrameDataValue>(
        &mut self,
        name: impl Into<String>,
        type_name: impl Into<String>,
    ) -> Result<FrameDataKey<T>, GraphError> {
        let desc = FrameDataDesc::for_value::<T>(name, type_name);
        let id = self.create_frame_data(desc)?;
        Ok(FrameDataKey::from_id(id))
    }

    /// Look up a previously registered key when its layout matches `T`.
    pub fn frame_data_key<T: FrameDataValue>(&self, name: &str) -> Option<FrameDataKey<T>> {
        let id = self.frame_data_id(name)?;
        let desc = self.frame_data_desc(id)?;
        let size = u32::try_from(std::mem::size_of::<T>()).ok()?;
        let align = u32::try_from(std::mem::align_of::<T>()).ok()?;
        if desc.size == size && desc.align == align {
            Some(FrameDataKey::from_id(id))
        } else {
            None
        }
    }

    pub fn frame_data_desc(&self, id: FrameDataId) -> Option<&FrameDataDesc> {
        self.frame_data.get(id.0 as usize)
    }

    pub fn frame_data_id(&self, name: &str) -> Option<FrameDataId> {
        self.frame_data_by_name.get(name).copied()
    }

    /// Render a deterministic human-readable debug dump of a compiled plan.
    ///
    /// Output includes pass order, retained resources, dependency edges,
    /// semantic barriers, lifetime ranges, and alias slots/barriers.
    pub fn dump_plan(&self, plan: &ExecutionPlan) -> String {
        self.dump_plan_internal(plan, None)
    }

    /// Render a plan dump that also lists resolved resource sizes.
    pub fn dump_plan_with_resolution(
        &self,
        plan: &ExecutionPlan,
        resolution: &ResolutionPlan,
    ) -> String {
        self.dump_plan_internal(plan, Some(resolution))
    }

    fn dump_plan_internal(
        &self,
        plan: &ExecutionPlan,
        resolution: Option<&ResolutionPlan>,
    ) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "RenderGraph plan");
        let _ = writeln!(out, "passes: {}", plan.passes().len());
        for (index, &pass_id) in plan.passes().iter().enumerate() {
            let Some(pass) = self.pass(pass_id) else {
                let _ = writeln!(out, "  [{index}] {}", self.pass_label(pass_id));
                continue;
            };
            let reads: Vec<String> = pass
                .reads
                .iter()
                .map(|resource| self.resource_label(*resource))
                .collect();
            let writes: Vec<String> = pass
                .writes
                .iter()
                .map(|resource| self.resource_label(*resource))
                .collect();
            let _ = writeln!(
                out,
                "  [{index}] {} kind={:?} side_effect={} reads=[{}] writes=[{}]",
                self.pass_label(pass_id),
                pass.kind,
                pass.side_effect,
                reads.join(", "),
                writes.join(", ")
            );
        }
        let _ = writeln!(out, "queue_assignments: {}", plan.queue_assignments().len());
        for assignment in plan.queue_assignments() {
            let _ = writeln!(
                out,
                "  {} queue={:?} requested={:?} fallback={}",
                self.pass_label(assignment.pass),
                assignment.queue,
                assignment.requested,
                assignment.fallback_applied
            );
        }
        let _ = writeln!(
            out,
            "queue_synchronizations: {}",
            plan.queue_synchronizations().len()
        );
        for sync in plan.queue_synchronizations() {
            let _ = writeln!(
                out,
                "  {} ({:?}) -> {} ({:?}) reason={:?}",
                self.pass_label(sync.from_pass),
                sync.from_queue,
                self.pass_label(sync.to_pass),
                sync.to_queue,
                sync.reason
            );
        }
        let _ = writeln!(
            out,
            "render_pass_groups: {}",
            plan.render_pass_groups().len()
        );
        for group in plan.render_pass_groups() {
            let passes: Vec<String> = group
                .passes
                .iter()
                .map(|pass| self.pass_label(*pass))
                .collect();
            let attachments: Vec<String> = group
                .attachments
                .iter()
                .map(|resource| self.resource_label(*resource))
                .collect();
            let _ = writeln!(
                out,
                "  group {}: passes=[{}] attachments=[{}]",
                group.index,
                passes.join(", "),
                attachments.join(", ")
            );
        }
        let _ = writeln!(
            out,
            "render_pass_lowerings: {}",
            plan.render_pass_group_lowerings().len()
        );
        for lowering in plan.render_pass_group_lowerings() {
            let _ = writeln!(out, "  group {}:", lowering.group_index);
            for attachment in &lowering.attachments {
                let resolve = attachment
                    .resolve_target
                    .map(|target| format!(" resolve={}", self.resource_label(target)))
                    .unwrap_or_default();
                let _ = writeln!(
                    out,
                    "    {} role={:?} load={:?} store={:?} passes=[{}..{}] read_only={} memoryless={}{}",
                    self.resource_label(attachment.resource),
                    attachment.role,
                    attachment.load_op,
                    attachment.store_op,
                    self.pass_label(attachment.first_pass),
                    self.pass_label(attachment.last_pass),
                    attachment.read_only,
                    attachment.memoryless_candidate,
                    resolve
                );
            }
            for subpass in &lowering.subpasses {
                let _ = writeln!(
                    out,
                    "    subpass {} pass={}",
                    subpass.index,
                    self.pass_label(subpass.pass)
                );
                let color_labels: Vec<String> = subpass
                    .color_attachments
                    .iter()
                    .map(|resource| self.resource_label(*resource))
                    .collect();
                let input_labels: Vec<String> = subpass
                    .input_attachments
                    .iter()
                    .map(|resource| self.resource_label(*resource))
                    .collect();
                let resolve_labels: Vec<String> = subpass
                    .resolve_attachments
                    .iter()
                    .map(|resource| self.resource_label(*resource))
                    .collect();
                let preserve_labels: Vec<String> = subpass
                    .preserve_attachments
                    .iter()
                    .map(|resource| self.resource_label(*resource))
                    .collect();
                let _ = writeln!(
                    out,
                    "      bindings color=[{}] input=[{}] depth={} resolve=[{}] preserve=[{}]",
                    color_labels.join(", "),
                    input_labels.join(", "),
                    subpass
                        .depth_stencil
                        .map(|resource| self.resource_label(resource))
                        .unwrap_or_else(|| "-".to_string()),
                    resolve_labels.join(", "),
                    preserve_labels.join(", ")
                );
                for dependency in &subpass.dependencies_before {
                    let _ = writeln!(
                        out,
                        "      dependency {} -> {} resource={} kind={:?} region_scoped={}",
                        dependency.from_subpass,
                        dependency.to_subpass,
                        self.resource_label(dependency.resource),
                        dependency.kind,
                        dependency.region_scoped
                    );
                }
            }
        }
        let _ = writeln!(out, "queue_submissions: {}", plan.queue_submissions().len());
        for submission in plan.queue_submissions() {
            let _ = writeln!(
                out,
                "  queue {:?}: items={} waits={} signals={}",
                submission.queue,
                submission.items.len(),
                submission.waits.len(),
                submission.signals.len()
            );
            for item in &submission.items {
                match item {
                    QueueWorkItem::RenderPass {
                        group_index,
                        passes,
                    } => {
                        let labels: Vec<String> =
                            passes.iter().map(|pass| self.pass_label(*pass)).collect();
                        let _ = writeln!(
                            out,
                            "    render_pass group={} passes=[{}]",
                            group_index,
                            labels.join(", ")
                        );
                    }
                    QueueWorkItem::StandalonePass(pass) => {
                        let _ = writeln!(out, "    pass {}", self.pass_label(*pass));
                    }
                }
            }
            for signal in &submission.signals {
                let _ = writeln!(
                    out,
                    "    signal after {} value={}",
                    self.pass_label(signal.after_pass),
                    signal.value
                );
            }
            for wait in &submission.waits {
                let _ = writeln!(
                    out,
                    "    wait before {} <- {}({:?}) value={} reason={:?}",
                    self.pass_label(wait.before_pass),
                    self.pass_label(wait.from_pass),
                    wait.from_queue,
                    wait.value,
                    wait.reason
                );
            }
        }
        let _ = writeln!(out, "resources: {}", plan.resources().len());
        for &resource_id in plan.resources() {
            let Some(desc) = self.resource(resource_id) else {
                let _ = writeln!(out, "  {}", self.resource_label(resource_id));
                continue;
            };
            let lifetime = plan
                .lifetime(resource_id)
                .map(|range| {
                    format!(
                        "passes[{}..{}] {}..{}",
                        range.first_index,
                        range.last_index,
                        self.pass_label(range.first_pass),
                        self.pass_label(range.last_pass)
                    )
                })
                .unwrap_or_else(|| "<unused>".to_string());
            let alias = plan
                .alias_slot_of(resource_id)
                .map(|slot| slot.to_string())
                .unwrap_or_else(|| "-".to_string());
            let _ = writeln!(
                out,
                "  {} kind={:?} lifetime={:?} size={:?} formats={:?} samples={:?} initial={:?} flags=0x{:X} range={} alias={}",
                self.resource_label(resource_id),
                desc.kind,
                desc.lifetime,
                desc.size,
                desc.formats,
                desc.sample_counts,
                desc.initial_state,
                desc.flags.bits(),
                lifetime,
                alias
            );
        }
        let _ = writeln!(out, "dependencies: {}", plan.dependencies().len());
        for edge in plan.dependencies() {
            let _ = writeln!(
                out,
                "  {} -> {} reason={:?}",
                self.pass_label(edge.from),
                self.pass_label(edge.to),
                edge.reason
            );
        }
        let _ = writeln!(out, "barriers: {}", plan.barriers().len());
        for barrier in plan.barriers() {
            let _ = writeln!(
                out,
                "  before {}: {} {:?} -> {:?} ({:?})",
                self.pass_label(barrier.before_pass),
                self.resource_label(barrier.resource),
                barrier.before,
                barrier.after,
                barrier.reason
            );
        }
        let _ = writeln!(out, "alias_slots: {}", plan.alias_slots().len());
        for slot in plan.alias_slots() {
            let resources: Vec<String> = slot
                .resources
                .iter()
                .map(|resource| self.resource_label(*resource))
                .collect();
            let _ = writeln!(out, "  slot {}: {}", slot.index, resources.join(" -> "));
        }
        let _ = writeln!(out, "alias_barriers: {}", plan.alias_barriers().len());
        for barrier in plan.alias_barriers() {
            let _ = writeln!(
                out,
                "  before {}: slot {} {} -> {}",
                self.pass_label(barrier.before_pass),
                barrier.slot,
                self.resource_label(barrier.previous),
                self.resource_label(barrier.next)
            );
        }
        let frame_data = plan.frame_data();
        let _ = writeln!(out, "frame_data: {}", frame_data.slots().len());
        let _ = writeln!(out, "frame_data_buffer_bytes: {}", frame_data.buffer_size());
        let prepare_passes: Vec<String> = frame_data
            .prepare_passes()
            .iter()
            .map(|pass| self.pass_label(*pass))
            .collect();
        let _ = writeln!(out, "frame_data_prepare: [{}]", prepare_passes.join(", "));
        for slot in frame_data.slots() {
            let producer = slot
                .producer
                .map(|pass| self.pass_label(pass))
                .unwrap_or_else(|| "<default>".to_string());
            let consumers: Vec<String> = slot
                .consumers
                .iter()
                .map(|pass| self.pass_label(*pass))
                .collect();
            let _ = writeln!(
                out,
                "  key {}#{} type={} version={} offset={} size={} align={} producer={} consumers=[{}] default={}",
                slot.name,
                slot.key.0,
                slot.type_name,
                slot.layout_version,
                slot.offset,
                slot.size,
                slot.align,
                producer,
                consumers.join(", "),
                slot.default_value.is_some() || slot.uses_default
            );
        }
        if let Some(resolution) = resolution {
            let viewport = resolution.viewport();
            let _ = writeln!(
                out,
                "resolution: viewport={}x{}",
                viewport.width, viewport.height
            );
            for (resource_id, size) in resolution.resources() {
                let samples = resolution.resource_sample_count(*resource_id).unwrap_or(1);
                let format = resolution
                    .resource_format(*resource_id)
                    .map(|format| format!("{format:?}"))
                    .unwrap_or_else(|| "None".to_string());
                let _ = writeln!(
                    out,
                    "  {} size={} samples={} format={}",
                    self.resource_label(*resource_id),
                    format_resource_size(*size),
                    samples,
                    format
                );
            }
        }
        out
    }

    fn pass_label(&self, pass_id: PassId) -> String {
        match self.pass(pass_id) {
            Some(desc) => format!("{}#{}", desc.name, pass_id.0),
            None => format!("pass#{}", pass_id.0),
        }
    }

    fn resource_label(&self, resource_id: ResourceId) -> String {
        match self.resource(resource_id) {
            Some(desc) => format!("{}#{}", desc.name, resource_id.0),
            None => format!("resource#{}", resource_id.0),
        }
    }

    /// Evaluate resource size expressions for a concrete viewport extent.
    ///
    /// Scaling uses ceiling division so target resources are never undersized;
    /// relative extents preserve the base resource depth for volume textures.
    pub fn resolve(&self, viewport: ViewportExtent) -> Result<ResolutionPlan, GraphError> {
        self.resolve_internal(viewport, None)
    }

    /// Resolve sizes, selected formats, and sample counts against frozen
    /// device capabilities. Candidate formats and sample counts are filtered
    /// by the access requirements of each resource.
    pub fn resolve_with_caps(
        &self,
        viewport: ViewportExtent,
        caps: &resonate_rhi::DeviceCaps,
    ) -> Result<ResolutionPlan, GraphError> {
        self.resolve_internal(viewport, Some(caps))
    }

    fn resolve_internal(
        &self,
        viewport: ViewportExtent,
        caps: Option<&resonate_rhi::DeviceCaps>,
    ) -> Result<ResolutionPlan, GraphError> {
        if viewport.width == 0 || viewport.height == 0 {
            return Err(GraphError::InvalidResolution(
                "viewport width and height must be greater than zero".to_string(),
            ));
        }
        let requirements: Vec<FormatRequirements> = if caps.is_some() {
            (0..self.resources.len())
                .map(|index| self.format_requirements(ResourceId(index as u32)))
                .collect()
        } else {
            Vec::new()
        };
        let mut sizes = Vec::with_capacity(self.resources.len());
        let mut sample_counts = Vec::with_capacity(self.resources.len());
        let mut formats = Vec::with_capacity(self.resources.len());
        for (index, desc) in self.resources.iter().enumerate() {
            let size = if desc.kind.is_texture() {
                match desc.size {
                    SizeExpr::Unspecified => ResourceSize::Unspecified,
                    SizeExpr::FixedExtent {
                        width,
                        height,
                        depth,
                    } => ResourceSize::TextureExtent(Extent {
                        width,
                        height,
                        depth,
                    }),
                    SizeExpr::ViewportScale {
                        numerator,
                        denominator,
                    } => ResourceSize::TextureExtent(Extent {
                        width: scale_dimension(viewport.width, numerator, denominator)?,
                        height: scale_dimension(viewport.height, numerator, denominator)?,
                        depth: 1,
                    }),
                    SizeExpr::RelativeExtent {
                        base,
                        numerator,
                        denominator,
                    } => {
                        let base_index = base.0 as usize;
                        if base_index >= index {
                            return Err(GraphError::InvalidResolution(format!(
                                "resource '{}' has relative base {base:?} that is not an earlier resource",
                                desc.name
                            )));
                        }
                        let base_desc = &self.resources[base_index];
                        if !base_desc.kind.is_texture() {
                            return Err(GraphError::InvalidResolution(format!(
                                "resource '{}' relative base {base:?} is not a texture",
                                desc.name
                            )));
                        }
                        match sizes[base_index] {
                            ResourceSize::TextureExtent(extent) => {
                                ResourceSize::TextureExtent(Extent {
                                    width: scale_dimension(extent.width, numerator, denominator)?,
                                    height: scale_dimension(extent.height, numerator, denominator)?,
                                    depth: extent.depth,
                                })
                            }
                            ResourceSize::Unspecified => ResourceSize::Unspecified,
                            ResourceSize::BufferBytes(_) => {
                                return Err(GraphError::InvalidResolution(format!(
                                    "resource '{}' relative base {base:?} resolved to a non-texture size",
                                    desc.name
                                )));
                            }
                        }
                    }
                    SizeExpr::FixedBytes(_) => {
                        return Err(GraphError::InvalidResolution(format!(
                            "texture resource '{}' cannot resolve FixedBytes size",
                            desc.name
                        )));
                    }
                }
            } else {
                match desc.size {
                    SizeExpr::Unspecified => ResourceSize::Unspecified,
                    SizeExpr::FixedBytes(bytes) => ResourceSize::BufferBytes(bytes),
                    _ => {
                        return Err(GraphError::InvalidResolution(format!(
                            "non-texture resource '{}' cannot resolve an extent expression",
                            desc.name
                        )));
                    }
                }
            };
            sizes.push(size);
            let (selected_format, selected_samples) = if desc.kind.is_texture() {
                match caps {
                    Some(caps) => select_format_and_samples(desc, requirements[index], caps)?,
                    None => (desc.formats.first().copied(), selected_sample_count(desc)),
                }
            } else {
                (None, 1)
            };
            sample_counts.push((ResourceId(index as u32), selected_samples));
            if let Some(format) = selected_format {
                formats.push((ResourceId(index as u32), format));
            }
        }
        Ok(ResolutionPlan {
            viewport,
            resources: sizes
                .into_iter()
                .enumerate()
                .map(|(index, size)| (ResourceId(index as u32), size))
                .collect(),
            sample_counts,
            formats,
        })
    }

    fn format_requirements(&self, resource: ResourceId) -> FormatRequirements {
        let mut requirements = FormatRequirements::default();
        for pass in &self.passes {
            for (index, &candidate) in pass.reads.iter().enumerate() {
                if candidate == resource {
                    requirements.add_access(resolved_access(&pass.read_accesses[index]));
                }
            }
            for (index, &candidate) in pass.writes.iter().enumerate() {
                if candidate == resource {
                    requirements.add_access(resolved_access(&pass.write_accesses[index]));
                }
            }
        }
        requirements
    }

    pub fn add_pass(&mut self, desc: PassDesc) -> Result<PassId, GraphError> {
        if desc.name.trim().is_empty() {
            return Err(GraphError::InvalidPass(
                "pass name must not be empty".to_string(),
            ));
        }
        if self.pass_by_name.contains_key(&desc.name) {
            return Err(GraphError::DuplicatePassName(desc.name));
        }
        self.validate_unique_resources(&desc.name, "reads", &desc.reads)?;
        self.validate_unique_resources(&desc.name, "writes", &desc.writes)?;
        match (desc.kind, desc.queue_preference) {
            (PassKind::Compute, QueuePreference::Compute | QueuePreference::AsyncCompute)
            | (PassKind::Transfer, QueuePreference::Transfer)
            | (_, QueuePreference::Graphics) => {}
            (kind, preference) => {
                return Err(GraphError::InvalidPass(format!(
                    "pass '{}' of kind {kind:?} cannot use queue preference {preference:?}",
                    desc.name
                )));
            }
        }
        for &resource in desc.reads.iter().chain(desc.writes.iter()) {
            if self.resource(resource).is_none() {
                return Err(GraphError::UnknownResource(resource));
            }
        }
        let id = PassId(self.passes.len() as u32);
        let mut resolved = desc;
        if resolved.read_accesses.len() != resolved.reads.len()
            || resolved.write_accesses.len() != resolved.writes.len()
        {
            return Err(GraphError::InvalidPass(
                "pass access lists must match declared read/write resources".to_string(),
            ));
        }
        for index in 0..resolved.reads.len() {
            let resource = resolved.reads[index];
            let resource_desc = self
                .resource(resource)
                .expect("resource presence validated above");
            let access = match resolved.read_accesses[index] {
                AccessSpec::Default => default_read_access(resolved.kind, resource_desc.kind),
                AccessSpec::Explicit(access) => access,
            };
            validate_declared_access(id, resolved.kind, resource, resource_desc, access, false)?;
            resolved.read_accesses[index] = AccessSpec::Explicit(access);
        }
        for index in 0..resolved.writes.len() {
            let resource = resolved.writes[index];
            let resource_desc = self
                .resource(resource)
                .expect("resource presence validated above");
            let access = match resolved.write_accesses[index] {
                AccessSpec::Default => default_write_access(resolved.kind, resource_desc.kind),
                AccessSpec::Explicit(access) => access,
            };
            validate_declared_access(id, resolved.kind, resource, resource_desc, access, true)?;
            resolved.write_accesses[index] = AccessSpec::Explicit(access);
        }
        for index in 0..resolved.reads.len() {
            let resource = resolved.reads[index];
            let Some(write_index) = resolved
                .writes
                .iter()
                .position(|candidate| *candidate == resource)
            else {
                continue;
            };
            let read_role = attachment_role(resolved_access(&resolved.read_accesses[index]));
            let write_role =
                attachment_role(resolved_access(&resolved.write_accesses[write_index]));
            if let (Some(read_role), Some(write_role)) = (read_role, write_role)
                && read_role != write_role
            {
                return Err(GraphError::InvalidAccess {
                    pass: id,
                    resource,
                    message: format!(
                        "pass '{}' reads and writes the same resource with incompatible attachment roles {:?} and {:?}; same-pass attachment feedback loops are not supported",
                        resolved.name, read_role, write_role
                    ),
                });
            }
        }
        let mut produced = BTreeSet::new();
        for &key in &resolved.produces_frame_data {
            if key.0 as usize >= self.frame_data.len() {
                return Err(GraphError::UnknownFrameData(key));
            }
            if !produced.insert(key) {
                return Err(GraphError::InvalidPass(format!(
                    "pass '{}' produces frame data {key:?} more than once",
                    resolved.name
                )));
            }
        }
        let mut consumed = BTreeSet::new();
        for &key in &resolved.consumes_frame_data {
            if key.0 as usize >= self.frame_data.len() {
                return Err(GraphError::UnknownFrameData(key));
            }
            if !consumed.insert(key) {
                return Err(GraphError::InvalidPass(format!(
                    "pass '{}' consumes frame data {key:?} more than once",
                    resolved.name
                )));
            }
            if produced.contains(&key) {
                return Err(GraphError::InvalidPass(format!(
                    "pass '{}' both produces and consumes frame data {key:?}",
                    resolved.name
                )));
            }
        }
        self.validate_pass_resolve(id, &resolved)?;
        self.pass_by_name.insert(resolved.name.clone(), id);
        self.passes.push(resolved);
        Ok(id)
    }

    fn validate_pass_resolve(&self, pass_id: PassId, pass: &PassDesc) -> Result<(), GraphError> {
        if !matches!(pass.kind, PassKind::Graphics | PassKind::Transfer) {
            return Ok(());
        }
        let (sources, targets) = resolve_access_lists(pass);
        if sources.is_empty() && targets.is_empty() {
            return Ok(());
        }
        if sources.len() != targets.len() {
            return Err(GraphError::InvalidResolve {
                pass: pass_id,
                message: format!(
                    "pass '{}' declares {} ResolveSource reads and {} ResolveTarget writes; resolve requires one of each",
                    pass.name,
                    sources.len(),
                    targets.len()
                ),
            });
        }
        for (index, (&source, &target)) in sources.iter().zip(targets.iter()).enumerate() {
            if source == target {
                return Err(GraphError::InvalidResolve {
                    pass: pass_id,
                    message: format!(
                        "pass '{}' resolve pair {index} uses the same resource for source and target",
                        pass.name
                    ),
                });
            }
            let source_desc = &self.resources[source.0 as usize];
            let target_desc = &self.resources[target.0 as usize];
            if !matches!(
                source_desc.kind,
                ResourceKind::Texture2D | ResourceKind::Texture2DArray
            ) || !matches!(
                target_desc.kind,
                ResourceKind::Texture2D | ResourceKind::Texture2DArray
            ) {
                return Err(GraphError::InvalidResolve {
                    pass: pass_id,
                    message: format!(
                        "pass '{}' resolve pair {index} requires 2D textures, found {:?} -> {:?}",
                        pass.name, source_desc.kind, target_desc.kind
                    ),
                });
            }
            if source_desc.kind != target_desc.kind {
                return Err(GraphError::InvalidResolve {
                    pass: pass_id,
                    message: format!(
                        "pass '{}' resolve pair {index} mixes texture kinds {:?} and {:?}",
                        pass.name, source_desc.kind, target_desc.kind
                    ),
                });
            }
            let selected_source_format = source_desc.formats.first().copied();
            let selected_target_format = target_desc.formats.first().copied();
            if let (Some(source_format), Some(target_format)) =
                (selected_source_format, selected_target_format)
                && source_format != target_format
            {
                return Err(GraphError::InvalidResolve {
                    pass: pass_id,
                    message: format!(
                        "pass '{}' resolve pair {index} selects mismatched formats {:?} and {:?}",
                        pass.name, source_format, target_format
                    ),
                });
            }
            let is_depth = selected_source_format.is_some_and(TextureFormat::is_depth_stencil)
                || selected_target_format.is_some_and(TextureFormat::is_depth_stencil);
            if selected_source_format.is_some_and(TextureFormat::is_depth_stencil)
                != selected_target_format.is_some_and(TextureFormat::is_depth_stencil)
            {
                return Err(GraphError::InvalidResolve {
                    pass: pass_id,
                    message: format!(
                        "pass '{}' resolve pair {index} mixes depth/stencil and color formats",
                        pass.name
                    ),
                });
            }
            if is_depth && pass.kind != PassKind::Graphics {
                return Err(GraphError::InvalidResolve {
                    pass: pass_id,
                    message: format!(
                        "pass '{}' resolve pair {index} can only resolve depth/stencil formats in a graphics pass",
                        pass.name
                    ),
                });
            }
            let source_samples = effective_sample_counts(source_desc);
            let target_samples = effective_sample_counts(target_desc);
            if source_samples.first().copied().unwrap_or(1) <= 1 {
                return Err(GraphError::InvalidResolve {
                    pass: pass_id,
                    message: format!(
                        "pass '{}' resolve source must select a multisampled format, found sample counts {:?}",
                        pass.name, source_samples
                    ),
                });
            }
            if target_samples.first().copied().unwrap_or(1) != 1 {
                return Err(GraphError::InvalidResolve {
                    pass: pass_id,
                    message: format!(
                        "pass '{}' resolve target must select a single-sampled format, found sample counts {:?}",
                        pass.name, target_samples
                    ),
                });
            }
        }
        let source_set: BTreeSet<ResourceId> = sources.iter().copied().collect();
        if targets.iter().any(|target| source_set.contains(target)) {
            return Err(GraphError::InvalidResolve {
                pass: pass_id,
                message: format!(
                    "pass '{}' uses one resource as both resolve source and target",
                    pass.name
                ),
            });
        }
        Ok(())
    }

    pub fn pass_count(&self) -> usize {
        self.passes.len()
    }

    pub fn pass(&self, id: PassId) -> Option<&PassDesc> {
        self.passes.get(id.0 as usize)
    }

    pub fn pass_id(&self, name: &str) -> Option<PassId> {
        self.pass_by_name.get(name).copied()
    }

    /// Add an explicit ordering edge `from` before `to`.
    pub fn add_explicit_dependency(&mut self, from: PassId, to: PassId) -> Result<(), GraphError> {
        if self.pass(from).is_none() {
            return Err(GraphError::UnknownPass(from));
        }
        if self.pass(to).is_none() {
            return Err(GraphError::UnknownPass(to));
        }
        self.explicit_edges.push((from, to));
        Ok(())
    }

    /// Mark a resource as an external output root for culling.
    pub fn mark_output(&mut self, resource: ResourceId) -> Result<(), GraphError> {
        if self.resource(resource).is_none() {
            return Err(GraphError::UnknownResource(resource));
        }
        self.outputs.insert(resource);
        Ok(())
    }

    fn validate_unique_resources(
        &self,
        pass_name: &str,
        list: &str,
        resources: &[ResourceId],
    ) -> Result<(), GraphError> {
        let mut seen = BTreeSet::new();
        for &resource in resources {
            if !seen.insert(resource) {
                return Err(GraphError::InvalidPass(format!(
                    "pass '{pass_name}' lists resource {resource:?} more than once in {list}"
                )));
            }
        }
        Ok(())
    }

    fn validate_resource_contract(
        &self,
        id: ResourceId,
        desc: &ResourceDesc,
    ) -> Result<(), GraphError> {
        let contract_error = |message: String| GraphError::InvalidContract {
            resource: id,
            message,
        };
        if desc
            .owner
            .as_ref()
            .is_some_and(|owner| owner.trim().is_empty())
        {
            return Err(contract_error(
                "owner must not be an empty string".to_string(),
            ));
        }
        if desc.flags.contains(ResourceFlags::ALIASABLE)
            && desc.lifetime != ResourceLifetime::Transient
        {
            return Err(contract_error(format!(
                "ALIASABLE is only valid for Transient resources, not {:?}",
                desc.lifetime
            )));
        }
        if desc.flags.contains(ResourceFlags::ALIASABLE)
            && desc.flags.contains(ResourceFlags::READBACK)
        {
            return Err(contract_error(
                "readback resources cannot be aliased".to_string(),
            ));
        }
        if desc.flags.contains(ResourceFlags::MEMORYLESS)
            && desc.lifetime != ResourceLifetime::Transient
        {
            return Err(contract_error(
                "MEMORYLESS is only valid for Transient resources".to_string(),
            ));
        }

        if desc.kind.is_texture() {
            for &samples in &desc.sample_counts {
                if !matches!(samples, 1 | 2 | 4 | 8) {
                    return Err(contract_error(format!(
                        "unsupported sample count {samples}"
                    )));
                }
            }
            let mut seen_samples = BTreeSet::new();
            if desc
                .sample_counts
                .iter()
                .any(|samples| !seen_samples.insert(*samples))
            {
                return Err(contract_error(
                    "sample_counts must not contain duplicates".to_string(),
                ));
            }
            match desc.size {
                SizeExpr::Unspecified => {}
                SizeExpr::FixedExtent {
                    width,
                    height,
                    depth,
                } => {
                    if width == 0 || height == 0 || depth == 0 {
                        return Err(contract_error(
                            "FixedExtent dimensions must be greater than zero".to_string(),
                        ));
                    }
                }
                SizeExpr::ViewportScale {
                    numerator,
                    denominator,
                } => {
                    if numerator == 0 || denominator == 0 {
                        return Err(contract_error(
                            "ViewportScale numerator and denominator must be greater than zero"
                                .to_string(),
                        ));
                    }
                }
                SizeExpr::RelativeExtent {
                    base,
                    numerator,
                    denominator,
                } => {
                    if numerator == 0 || denominator == 0 {
                        return Err(contract_error(
                            "RelativeExtent numerator and denominator must be greater than zero"
                                .to_string(),
                        ));
                    }
                    if base == id {
                        return Err(contract_error(
                            "RelativeExtent cannot reference the resource itself".to_string(),
                        ));
                    }
                    if base.0 >= id.0 || self.resource(base).is_none() {
                        return Err(contract_error(format!(
                            "RelativeExtent base {base:?} must reference an earlier existing texture"
                        )));
                    }
                    if !self
                        .resource(base)
                        .expect("base presence checked above")
                        .kind
                        .is_texture()
                    {
                        return Err(contract_error(format!(
                            "RelativeExtent base {base:?} is not a texture"
                        )));
                    }
                }
                SizeExpr::FixedBytes(_) => {
                    return Err(contract_error(
                        "texture resources cannot use FixedBytes size".to_string(),
                    ));
                }
            }
        } else {
            if !desc.formats.is_empty() {
                return Err(contract_error(
                    "formats are only valid for texture resources".to_string(),
                ));
            }
            if !desc.sample_counts.is_empty() {
                return Err(contract_error(
                    "sample_counts are only valid for texture resources".to_string(),
                ));
            }
            match desc.size {
                SizeExpr::Unspecified => {}
                SizeExpr::FixedBytes(bytes) => {
                    if bytes == 0 {
                        return Err(contract_error(
                            "FixedBytes size must be greater than zero".to_string(),
                        ));
                    }
                }
                _ => {
                    return Err(contract_error(
                        "buffer-like resources must use Unspecified or FixedBytes size".to_string(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Compile the logical graph into an immutable execution plan using default device capabilities.
    pub fn compile(&self) -> Result<ExecutionPlan, GraphError> {
        self.compile_with_options(GraphCompileOptions::default())
    }

    /// Compile the logical graph into an immutable execution plan with explicit device queue capabilities.
    pub fn compile_with_options(
        &self,
        options: GraphCompileOptions,
    ) -> Result<ExecutionPlan, GraphError> {
        let mut edges = Vec::new();
        let mut seen_edges = BTreeSet::new();
        let pass_count = self.passes.len();
        let resource_count = self.resources.len();
        let frame_data_producers = self.collect_frame_data_producers()?;
        let mut last_writer: Vec<Option<PassId>> = vec![None; resource_count];
        let mut last_readers: Vec<Vec<PassId>> = vec![Vec::new(); resource_count];
        let mut deferred_readers: Vec<Vec<PassId>> = vec![Vec::new(); resource_count];
        let mut unresolved_reads: Vec<(PassId, ResourceId)> = Vec::new();

        for (index, pass) in self.passes.iter().enumerate() {
            let pass_id = PassId(index as u32);
            let mut write_set: BTreeSet<ResourceId> = pass.writes.iter().copied().collect();
            for (read_index, &resource) in pass.reads.iter().enumerate() {
                if resolved_access(&pass.read_accesses[read_index]).writes() {
                    write_set.insert(resource);
                }
            }

            for &resource in &pass.reads {
                if let Some(writer) = last_writer[resource.0 as usize] {
                    push_edge(
                        &mut edges,
                        &mut seen_edges,
                        DependencyEdge {
                            from: writer,
                            to: pass_id,
                            reason: DependencyReason::ReadAfterWrite { resource },
                        },
                    );
                } else {
                    deferred_readers[resource.0 as usize].push(pass_id);
                }
            }

            for &resource in &write_set {
                let slot = resource.0 as usize;
                let first_writer = last_writer[slot].is_none();
                if let Some(writer) = last_writer[slot] {
                    push_edge(
                        &mut edges,
                        &mut seen_edges,
                        DependencyEdge {
                            from: writer,
                            to: pass_id,
                            reason: DependencyReason::WriteAfterWrite { resource },
                        },
                    );
                }
                for &reader in &last_readers[slot] {
                    if reader == pass_id {
                        continue;
                    }
                    push_edge(
                        &mut edges,
                        &mut seen_edges,
                        DependencyEdge {
                            from: reader,
                            to: pass_id,
                            reason: DependencyReason::WriteAfterRead { resource },
                        },
                    );
                }
                last_writer[slot] = Some(pass_id);
                last_readers[slot].clear();
                if first_writer {
                    let deferred = std::mem::take(&mut deferred_readers[slot]);
                    for reader in deferred {
                        if reader == pass_id {
                            if self.resources[slot].lifetime == ResourceLifetime::Transient
                                && !pass.writes.contains(&resource)
                            {
                                unresolved_reads.push((reader, resource));
                            }
                            continue;
                        }
                        push_edge(
                            &mut edges,
                            &mut seen_edges,
                            DependencyEdge {
                                from: pass_id,
                                to: reader,
                                reason: DependencyReason::ReadAfterWrite { resource },
                            },
                        );
                        last_readers[slot].push(reader);
                    }
                }
            }

            for &resource in &pass.reads {
                if !write_set.contains(&resource) && last_writer[resource.0 as usize].is_some() {
                    last_readers[resource.0 as usize].push(pass_id);
                }
            }
        }

        for (slot, readers) in deferred_readers.iter().enumerate() {
            let resource = ResourceId(slot as u32);
            if last_writer[slot].is_none() {
                for &reader in readers {
                    unresolved_reads.push((reader, resource));
                }
            }
        }

        for (index, pass) in self.passes.iter().enumerate() {
            let pass_id = PassId(index as u32);
            for &key in &pass.consumes_frame_data {
                if let Some(&producer) = frame_data_producers.get(&key)
                    && producer != pass_id
                {
                    push_edge(
                        &mut edges,
                        &mut seen_edges,
                        DependencyEdge {
                            from: producer,
                            to: pass_id,
                            reason: DependencyReason::FrameData { key },
                        },
                    );
                }
            }
        }

        for &(from, to) in &self.explicit_edges {
            if from == to {
                return Err(GraphError::DependencyCycle(vec![from]));
            }
            push_edge(
                &mut edges,
                &mut seen_edges,
                DependencyEdge {
                    from,
                    to,
                    reason: DependencyReason::Explicit,
                },
            );
        }

        let keep = self.compute_kept_passes(&edges)?;
        let passes: Vec<PassId> = (0..pass_count)
            .map(|index| PassId(index as u32))
            .filter(|pass| keep.contains(pass))
            .collect();
        let pass_set: BTreeSet<PassId> = passes.iter().copied().collect();
        let mut missing_frame_data = Vec::new();
        for &pass_id in &passes {
            let pass = &self.passes[pass_id.0 as usize];
            for &key in &pass.consumes_frame_data {
                if frame_data_producers.contains_key(&key) {
                    continue;
                }
                let desc = &self.frame_data[key.0 as usize];
                if !desc.optional && desc.default_value.is_none() {
                    missing_frame_data.push((pass_id, key));
                }
            }
        }
        missing_frame_data.sort();
        if let Some((pass, key)) = missing_frame_data.first().copied() {
            return Err(GraphError::MissingFrameDataProducer { pass, key });
        }
        let mut missing_reads: Vec<(PassId, ResourceId)> = unresolved_reads
            .into_iter()
            .filter(|(pass, resource)| {
                pass_set.contains(pass)
                    && self.resources[resource.0 as usize].lifetime == ResourceLifetime::Transient
            })
            .collect();
        missing_reads.sort();
        missing_reads.dedup();
        if let Some((pass, resource)) = missing_reads.first().copied() {
            return Err(GraphError::MissingProducer { pass, resource });
        }
        let dependencies: Vec<DependencyEdge> = edges
            .into_iter()
            .filter(|edge| pass_set.contains(&edge.from) && pass_set.contains(&edge.to))
            .collect();
        let ordered = topological_order(&passes, &dependencies)?;

        let mut used_resources = BTreeSet::new();
        for &pass_id in &ordered {
            let pass = &self.passes[pass_id.0 as usize];
            used_resources.extend(pass.reads.iter().copied());
            used_resources.extend(pass.writes.iter().copied());
        }
        let resources: Vec<ResourceId> = used_resources.iter().copied().collect();
        let mut usages = Vec::with_capacity(resources.len());
        for &resource in &resources {
            let mut usage = ResourceUsage {
                resource,
                first_pass: None,
                last_pass: None,
                read_count: 0,
                write_count: 0,
            };
            for &pass_id in &ordered {
                let pass = &self.passes[pass_id.0 as usize];
                let reads = pass.reads.contains(&resource);
                let writes = self.pass_writes_resource(pass_id, resource);
                if reads || writes {
                    usage.first_pass.get_or_insert(pass_id);
                    usage.last_pass = Some(pass_id);
                    if reads {
                        usage.read_count = usage.read_count.saturating_add(1);
                    }
                    if writes {
                        usage.write_count = usage.write_count.saturating_add(1);
                    }
                }
            }
            usages.push(usage);
        }
        let accesses = self.collect_accesses(&ordered);
        let barriers = self.plan_barriers(&ordered);
        let lifetimes = self.compute_lifetimes(&ordered, &resources);
        let (queue_assignments, queue_of) = self.assign_pass_queues(&ordered, options);
        let queue_syncs = self.plan_queue_synchronizations(&dependencies, &queue_of);
        let render_pass_groups =
            self.plan_render_pass_groups(&ordered, &queue_of, &barriers, &dependencies, options);
        let render_pass_group_lowerings =
            self.lower_render_pass_groups(&ordered, &render_pass_groups, &accesses, &usages)?;
        for &resource in &resources {
            if self.resources[resource.0 as usize]
                .flags
                .contains(ResourceFlags::MEMORYLESS)
                && !render_pass_group_lowerings.iter().any(|lowering| {
                    lowering.attachments.iter().any(|attachment| {
                        attachment.resource == resource && attachment.memoryless_candidate
                    })
                })
            {
                return Err(GraphError::InvalidContract {
                    resource,
                    message: "MEMORYLESS resource must be produced and consumed inside one render pass group without load/store or external retention".to_string(),
                });
            }
        }
        let queue_submissions =
            self.lower_queue_submissions(&ordered, &render_pass_groups, &queue_of, &queue_syncs);
        let (alias_slots, alias_barriers) = self.plan_aliases(&lifetimes, &accesses, &queue_of);
        let frame_data = self.build_frame_data_plan(&ordered, &frame_data_producers)?;
        Ok(ExecutionPlan {
            passes: ordered,
            resources,
            dependencies,
            usages,
            accesses,
            barriers,
            lifetimes,
            alias_slots,
            alias_barriers,
            queue_assignments,
            queue_syncs,
            render_pass_groups,
            render_pass_group_lowerings,
            queue_submissions,
            frame_data,
        })
    }

    fn collect_frame_data_producers(&self) -> Result<BTreeMap<FrameDataId, PassId>, GraphError> {
        let mut producers = BTreeMap::new();
        for (index, pass) in self.passes.iter().enumerate() {
            let pass_id = PassId(index as u32);
            for &key in &pass.produces_frame_data {
                if let Some(first) = producers.insert(key, pass_id) {
                    return Err(GraphError::DuplicateFrameDataProducer {
                        key,
                        first,
                        second: pass_id,
                    });
                }
            }
        }
        Ok(producers)
    }

    fn build_frame_data_plan(
        &self,
        ordered: &[PassId],
        producers: &BTreeMap<FrameDataId, PassId>,
    ) -> Result<FrameDataPlan, GraphError> {
        let ordered_set: BTreeSet<PassId> = ordered.iter().copied().collect();
        let mut used = BTreeSet::new();
        for &pass_id in ordered {
            let pass = &self.passes[pass_id.0 as usize];
            used.extend(pass.produces_frame_data.iter().copied());
            used.extend(pass.consumes_frame_data.iter().copied());
        }
        let prepare_order: Vec<PassId> = ordered
            .iter()
            .copied()
            .filter(|pass_id| {
                !self.passes[pass_id.0 as usize]
                    .produces_frame_data
                    .is_empty()
            })
            .collect();
        let mut slots = Vec::with_capacity(used.len());
        let mut offset = 0u64;
        let mut max_align = 1u64;
        for key in used {
            let desc = &self.frame_data[key.0 as usize];
            let align = u64::from(desc.align);
            offset = align_up(offset, align)?;
            let end = offset.checked_add(u64::from(desc.size)).ok_or_else(|| {
                GraphError::InvalidFrameDataLayout(format!(
                    "frame data '{}' layout overflows u64",
                    desc.name
                ))
            })?;
            let producer = producers
                .get(&key)
                .copied()
                .filter(|pass_id| ordered_set.contains(pass_id));
            let consumers: Vec<PassId> = ordered
                .iter()
                .copied()
                .filter(|pass_id| {
                    self.passes[pass_id.0 as usize]
                        .consumes_frame_data
                        .contains(&key)
                })
                .collect();
            slots.push(FrameDataSlot {
                key,
                name: desc.name.clone(),
                type_name: desc.type_name.clone(),
                layout_version: desc.layout_version,
                offset,
                size: desc.size,
                align: desc.align,
                producer,
                consumers,
                uses_default: producer.is_none(),
                default_value: desc.default_value.clone(),
            });
            offset = end;
            max_align = max_align.max(align);
        }
        let buffer_size = if slots.is_empty() {
            0
        } else {
            align_up(offset, max_align)?
        };
        Ok(FrameDataPlan {
            slots,
            buffer_size,
            prepare_order,
        })
    }

    fn compute_lifetimes(
        &self,
        ordered: &[PassId],
        resources: &[ResourceId],
    ) -> Vec<ResourceLifetimeRange> {
        let mut lifetimes = Vec::with_capacity(resources.len());
        for &resource in resources {
            let mut first = None;
            let mut last = None;
            for (index, &pass_id) in ordered.iter().enumerate() {
                let pass = &self.passes[pass_id.0 as usize];
                if pass.reads.contains(&resource) || pass.writes.contains(&resource) {
                    if first.is_none() {
                        first = Some((pass_id, index));
                    }
                    last = Some((pass_id, index));
                }
            }
            let (first_pass, first_index) =
                first.expect("used resource appears in a retained pass");
            let (last_pass, last_index) = last.expect("used resource appears in a retained pass");
            lifetimes.push(ResourceLifetimeRange {
                resource,
                first_pass,
                last_pass,
                first_index,
                last_index,
            });
        }
        lifetimes
    }

    fn plan_render_pass_groups(
        &self,
        ordered: &[PassId],
        queue_of: &BTreeMap<PassId, QueueKind>,
        barriers: &[ResourceBarrier],
        dependencies: &[DependencyEdge],
        options: GraphCompileOptions,
    ) -> Vec<RenderPassGroup> {
        let mut raw_groups: Vec<(Vec<PassId>, BTreeMap<ResourceId, AttachmentRole>)> = Vec::new();
        let mut current: Option<RenderPassGroupBuilder> = None;
        for &pass_id in ordered {
            let pass = &self.passes[pass_id.0 as usize];
            if pass.kind != PassKind::Graphics
                || queue_of.get(&pass_id).copied() != Some(QueueKind::Graphics)
            {
                if let Some(builder) = current.take() {
                    raw_groups.push((builder.passes, builder.attachments));
                }
                continue;
            }
            let attachments = self.pass_attachment_map(pass);
            let resolve_targets = self.pass_resolve_targets(pass);
            let mergeable = pass.merge_policy == PassMergePolicy::Allow
                && attachments.as_ref().is_some_and(|map| {
                    !map.is_empty()
                        && !pass_blocks_render_pass_merge(pass, map)
                        && map
                            .keys()
                            .all(|resource| !resolve_targets.contains(resource))
                });
            if let Some(builder) = current.take() {
                if builder.mergeable
                    && mergeable
                    && u32::try_from(builder.passes.len())
                        .is_ok_and(|count| count < options.max_subpasses_per_render_pass)
                {
                    let candidate = attachments
                        .as_ref()
                        .expect("mergeable pass has an attachment map");
                    if let Some(union) =
                        self.merge_attachment_maps(&builder.attachments, candidate, options)
                        && builder
                            .resolve_targets
                            .iter()
                            .all(|resource| !union.contains_key(resource))
                        && resolve_targets
                            .iter()
                            .all(|resource| !union.contains_key(resource))
                        && builder.resolve_targets.is_disjoint(&resolve_targets)
                        && self.can_merge_render_pass(
                            pass_id,
                            &builder.passes,
                            &union,
                            candidate,
                            barriers,
                            dependencies,
                        )
                    {
                        let mut merged = RenderPassGroupBuilder {
                            passes: builder.passes,
                            attachments: union,
                            resolve_targets: builder.resolve_targets,
                            mergeable: true,
                        };
                        merged.passes.push(pass_id);
                        merged.resolve_targets.extend(resolve_targets);
                        current = Some(merged);
                        continue;
                    }
                }
                raw_groups.push((builder.passes, builder.attachments));
            }
            current = Some(RenderPassGroupBuilder {
                passes: vec![pass_id],
                attachments: attachments.unwrap_or_default(),
                resolve_targets,
                mergeable,
            });
        }
        if let Some(builder) = current.take() {
            raw_groups.push((builder.passes, builder.attachments));
        }
        raw_groups
            .into_iter()
            .enumerate()
            .map(|(index, (passes, attachments))| RenderPassGroup {
                index: index as u32,
                passes,
                attachments: attachments.into_keys().collect(),
            })
            .collect()
    }

    fn lower_queue_submissions(
        &self,
        ordered: &[PassId],
        render_pass_groups: &[RenderPassGroup],
        queue_of: &BTreeMap<PassId, QueueKind>,
        queue_syncs: &[QueueSynchronization],
    ) -> Vec<QueueSubmissionPlan> {
        fn queue_index(queue: QueueKind) -> usize {
            match queue {
                QueueKind::Graphics => 0,
                QueueKind::Compute => 1,
                QueueKind::Transfer => 2,
            }
        }
        const QUEUES: [QueueKind; 3] =
            [QueueKind::Graphics, QueueKind::Compute, QueueKind::Transfer];
        let mut items: [Vec<QueueWorkItem>; 3] = std::array::from_fn(|_| Vec::new());
        let mut pass_to_group: BTreeMap<PassId, u32> = BTreeMap::new();
        for group in render_pass_groups {
            for &pass in &group.passes {
                pass_to_group.insert(pass, group.index);
            }
        }
        let mut emitted_groups = BTreeSet::new();
        for &pass_id in ordered {
            let Some(&queue) = queue_of.get(&pass_id) else {
                continue;
            };
            if let Some(&group_index) = pass_to_group.get(&pass_id) {
                if emitted_groups.insert(group_index)
                    && let Some(group) = render_pass_groups
                        .iter()
                        .find(|group| group.index == group_index)
                {
                    items[queue_index(queue)].push(QueueWorkItem::RenderPass {
                        group_index,
                        passes: group.passes.clone(),
                    });
                }
            } else {
                items[queue_index(queue)].push(QueueWorkItem::StandalonePass(pass_id));
            }
        }
        let mut waits: [Vec<QueueWaitPlan>; 3] = std::array::from_fn(|_| Vec::new());
        let mut signals: [Vec<QueueSignalPlan>; 3] = std::array::from_fn(|_| Vec::new());
        let mut next_values = [0u64; 3];
        let mut signal_values: BTreeMap<(usize, PassId), u64> = BTreeMap::new();
        let mut sorted_syncs: Vec<&QueueSynchronization> = queue_syncs.iter().collect();
        sorted_syncs.sort_by_key(|sync| {
            (
                queue_index(sync.from_queue),
                sync.from_pass.0,
                queue_index(sync.to_queue),
                sync.to_pass.0,
                sync.reason,
            )
        });
        for sync in sorted_syncs {
            let from_queue = queue_index(sync.from_queue);
            let value = match signal_values.get(&(from_queue, sync.from_pass)) {
                Some(&value) => value,
                None => {
                    next_values[from_queue] = next_values[from_queue].saturating_add(1);
                    let value = next_values[from_queue];
                    signal_values.insert((from_queue, sync.from_pass), value);
                    signals[from_queue].push(QueueSignalPlan {
                        after_pass: sync.from_pass,
                        value,
                    });
                    value
                }
            };
            waits[queue_index(sync.to_queue)].push(QueueWaitPlan {
                before_pass: sync.to_pass,
                from_pass: sync.from_pass,
                from_queue: sync.from_queue,
                value,
                reason: sync.reason,
            });
        }
        for list in &mut waits {
            list.sort_by_key(|wait| {
                (
                    wait.before_pass.0,
                    queue_index(wait.from_queue),
                    wait.from_pass.0,
                    wait.reason,
                )
            });
        }
        for list in &mut signals {
            list.sort_by_key(|signal| signal.after_pass.0);
        }
        let mut plans = Vec::new();
        for (index, queue) in QUEUES.iter().enumerate() {
            if items[index].is_empty() && waits[index].is_empty() && signals[index].is_empty() {
                continue;
            }
            plans.push(QueueSubmissionPlan {
                queue: *queue,
                items: std::mem::take(&mut items[index]),
                waits: std::mem::take(&mut waits[index]),
                signals: std::mem::take(&mut signals[index]),
            });
        }
        plans
    }

    fn lower_render_pass_groups(
        &self,
        ordered: &[PassId],
        groups: &[RenderPassGroup],
        accesses: &[PassAccess],
        usages: &[ResourceUsage],
    ) -> Result<Vec<RenderPassGroupLowering>, GraphError> {
        #[derive(Clone, Copy)]
        struct ResolveBinding {
            target: ResourceId,
            depth_mode: DepthStencilResolveMode,
            stencil_mode: DepthStencilResolveMode,
        }
        let pass_index: BTreeMap<PassId, usize> = ordered
            .iter()
            .enumerate()
            .map(|(index, pass)| (*pass, index))
            .collect();
        let mut lowerings = Vec::with_capacity(groups.len());
        for group in groups {
            let mut resolves: BTreeMap<ResourceId, ResolveBinding> = BTreeMap::new();
            let mut resolve_targets: BTreeSet<ResourceId> = BTreeSet::new();
            for &pass_id in &group.passes {
                let pass = &self.passes[pass_id.0 as usize];
                let (sources, targets) = resolve_access_lists(pass);
                for (&source, &target) in sources.iter().zip(targets.iter()) {
                    let binding = ResolveBinding {
                        target,
                        depth_mode: pass.depth_resolve_mode,
                        stencil_mode: pass.stencil_resolve_mode,
                    };
                    if let Some(existing) = resolves.insert(source, binding) {
                        if existing.target != target {
                            return Err(GraphError::InvalidResolve {
                                pass: pass_id,
                                message: format!(
                                    "resource {source:?} resolves to both {:?} and {target:?} in one render pass group",
                                    existing.target
                                ),
                            });
                        }
                        if existing.depth_mode != binding.depth_mode
                            || existing.stencil_mode != binding.stencil_mode
                        {
                            return Err(GraphError::InvalidResolve {
                                pass: pass_id,
                                message: format!(
                                    "resource {source:?} resolves to {target:?} with conflicting depth resolve modes in one render pass group"
                                ),
                            });
                        }
                    }
                    if !resolve_targets.insert(target) {
                        return Err(GraphError::InvalidResolve {
                            pass: pass_id,
                            message: format!(
                                "resolve target {target:?} is written by more than one resolve in one render pass group"
                            ),
                        });
                    }
                }
            }
            let mut attachments = Vec::with_capacity(group.attachments.len());
            for &resource in &group.attachments {
                if resolve_targets.contains(&resource) {
                    return Err(GraphError::InvalidResolve {
                        pass: group.passes[0],
                        message: format!(
                            "resource {resource:?} is both a resolve target and a standalone attachment in one render pass group"
                        ),
                    });
                }
                if let Some(lowering) = self.lower_render_pass_attachment(
                    resource,
                    group,
                    &pass_index,
                    accesses,
                    usages,
                    resolves
                        .get(&resource)
                        .map(|binding| (binding.target, binding.depth_mode, binding.stencil_mode)),
                ) {
                    attachments.push(lowering);
                }
            }
            if let Some(source) = resolves.keys().find(|source| {
                !attachments
                    .iter()
                    .any(|lowering| lowering.resource == **source)
            }) {
                return Err(GraphError::InvalidResolve {
                    pass: group.passes[0],
                    message: format!(
                        "resolve source {source:?} is not an attachment of its render pass group"
                    ),
                });
            }
            let depth_count = attachments
                .iter()
                .filter(|attachment| attachment.role == AttachmentRole::DepthStencil)
                .count();
            if depth_count > 1 {
                return Err(GraphError::InvalidPass(format!(
                    "render pass group {} declares {depth_count} depth/stencil attachments; at most one is supported",
                    group.index
                )));
            }
            lowerings.push(RenderPassGroupLowering {
                group_index: group.index,
                subpasses: self.lower_render_pass_subpasses(group, accesses, &attachments),
                attachments,
            });
        }
        Ok(lowerings)
    }

    fn lower_render_pass_subpasses(
        &self,
        group: &RenderPassGroup,
        accesses: &[PassAccess],
        attachments: &[RenderPassAttachmentLowering],
    ) -> Vec<RenderPassSubpassPlan> {
        let pass_positions: BTreeMap<PassId, usize> = group
            .passes
            .iter()
            .enumerate()
            .map(|(position, pass)| (*pass, position))
            .collect();
        let mut last_writer: BTreeMap<ResourceId, u32> = BTreeMap::new();
        let mut last_readers: BTreeMap<ResourceId, Vec<u32>> = BTreeMap::new();
        let mut subpass_roles: Vec<BTreeMap<ResourceId, AttachmentRole>> =
            Vec::with_capacity(group.passes.len());
        let mut plans = Vec::with_capacity(group.passes.len());
        for (index, &pass_id) in group.passes.iter().enumerate() {
            let subpass = index as u32;
            let pass_accesses: Vec<&PassAccess> = accesses
                .iter()
                .filter(|access| access.pass == pass_id)
                .collect();
            let mut roles: BTreeMap<ResourceId, AttachmentRole> = BTreeMap::new();
            for access in &pass_accesses {
                if matches!(access.access, ResourceAccess::ResolveTarget) {
                    continue;
                }
                if let Some(role) = attachment_role(access.access) {
                    roles.entry(access.resource).or_insert(role);
                }
            }
            let write_resources: BTreeSet<ResourceId> = pass_accesses
                .iter()
                .filter(|access| {
                    access.is_write && !matches!(access.access, ResourceAccess::ResolveTarget)
                })
                .map(|access| access.resource)
                .collect();
            let mut dependencies: BTreeSet<(u32, ResourceId, DependencyReason)> = BTreeSet::new();
            for access in &pass_accesses {
                if !access.is_write
                    && let Some(&writer) = last_writer.get(&access.resource)
                {
                    dependencies.insert((
                        writer,
                        access.resource,
                        DependencyReason::ReadAfterWrite {
                            resource: access.resource,
                        },
                    ));
                }
            }
            for &resource in &write_resources {
                if let Some(&writer) = last_writer.get(&resource) {
                    dependencies.insert((
                        writer,
                        resource,
                        DependencyReason::WriteAfterWrite { resource },
                    ));
                }
                if let Some(readers) = last_readers.get(&resource) {
                    for &reader in readers {
                        if reader != subpass {
                            dependencies.insert((
                                reader,
                                resource,
                                DependencyReason::WriteAfterRead { resource },
                            ));
                        }
                    }
                }
            }
            let role_at = |from: u32, resource: ResourceId| -> AttachmentRole {
                if from == subpass {
                    roles.get(&resource).copied()
                } else {
                    subpass_roles
                        .get(from as usize)
                        .and_then(|map| map.get(&resource).copied())
                }
                .unwrap_or(AttachmentRole::Color)
            };
            let dependencies_before = dependencies
                .into_iter()
                .map(
                    |(from_subpass, resource, kind)| RenderPassSubpassDependency {
                        from_subpass,
                        to_subpass: subpass,
                        resource,
                        kind,
                        region_scoped: true,
                        src_role: role_at(from_subpass, resource),
                        dst_role: role_at(subpass, resource),
                    },
                )
                .collect();
            for &resource in &write_resources {
                last_writer.insert(resource, subpass);
                last_readers.remove(&resource);
            }
            for access in &pass_accesses {
                if !access.is_write && !write_resources.contains(&access.resource) {
                    let readers = last_readers.entry(access.resource).or_default();
                    if readers.last().copied() != Some(subpass) {
                        readers.push(subpass);
                    }
                }
            }
            let color_attachments = attachments
                .iter()
                .filter(|attachment| {
                    roles.get(&attachment.resource) == Some(&AttachmentRole::Color)
                })
                .map(|attachment| attachment.resource)
                .collect();
            let input_attachments = attachments
                .iter()
                .filter(|attachment| {
                    roles.get(&attachment.resource) == Some(&AttachmentRole::Input)
                })
                .map(|attachment| attachment.resource)
                .collect();
            let depth_stencil = attachments
                .iter()
                .find(|attachment| {
                    roles.get(&attachment.resource) == Some(&AttachmentRole::DepthStencil)
                })
                .map(|attachment| attachment.resource);
            let resolve_attachments = resolve_access_lists(&self.passes[pass_id.0 as usize]).1;
            let preserve_attachments = attachments
                .iter()
                .filter(|attachment| {
                    if roles.contains_key(&attachment.resource) {
                        return false;
                    }
                    let first = pass_positions
                        .get(&attachment.first_pass)
                        .copied()
                        .unwrap_or(usize::MAX);
                    let last = pass_positions
                        .get(&attachment.last_pass)
                        .copied()
                        .unwrap_or(0);
                    first < index && index < last
                })
                .map(|attachment| attachment.resource)
                .collect();
            subpass_roles.push(roles);
            plans.push(RenderPassSubpassPlan {
                index: subpass,
                pass: pass_id,
                dependencies_before,
                color_attachments,
                input_attachments,
                depth_stencil,
                resolve_attachments,
                preserve_attachments,
            });
        }
        plans
    }

    fn lower_render_pass_attachment(
        &self,
        resource: ResourceId,
        group: &RenderPassGroup,
        pass_index: &BTreeMap<PassId, usize>,
        accesses: &[PassAccess],
        usages: &[ResourceUsage],
        resolve: Option<(ResourceId, DepthStencilResolveMode, DepthStencilResolveMode)>,
    ) -> Option<RenderPassAttachmentLowering> {
        let mut has_color = false;
        let mut has_depth = false;
        let mut has_input = false;
        let mut first_pass = None;
        let mut last_pass = None;
        let mut first_access = None;
        let mut any_write = false;
        for &pass_id in &group.passes {
            let pass = &self.passes[pass_id.0 as usize];
            let entries = pass
                .writes
                .iter()
                .enumerate()
                .map(|(index, resource)| (*resource, resolved_access(&pass.write_accesses[index])))
                .chain(pass.reads.iter().enumerate().map(|(index, resource)| {
                    (*resource, resolved_access(&pass.read_accesses[index]))
                }));
            for (candidate, access) in entries {
                if candidate != resource {
                    continue;
                }
                let Some(access_role) = attachment_role(access) else {
                    continue;
                };
                match access_role {
                    AttachmentRole::Color => has_color = true,
                    AttachmentRole::DepthStencil => has_depth = true,
                    AttachmentRole::Input => has_input = true,
                }
                first_pass.get_or_insert(pass_id);
                last_pass = Some(pass_id);
                if first_access.is_none() {
                    first_access = Some(access);
                }
                if access.writes() {
                    any_write = true;
                }
            }
        }
        let role = if has_color {
            AttachmentRole::Color
        } else if has_depth {
            AttachmentRole::DepthStencil
        } else if has_input {
            AttachmentRole::Input
        } else {
            return None;
        };
        let first_pass = first_pass?;
        let last_pass = last_pass?;
        let usage = usages.iter().find(|usage| usage.resource == resource);
        let lifetime = self.resources[resource.0 as usize].lifetime;
        let first_attach_index = *pass_index.get(&first_pass)?;
        let has_prior_use = usage
            .and_then(|usage| usage.first_pass)
            .and_then(|pass| pass_index.get(&pass))
            .is_some_and(|&index| index < first_attach_index);
        let needs_initial = lifetime != ResourceLifetime::Transient || has_prior_use;
        let load_op = match first_access.and_then(|access| access.load_op()) {
            Some(AttachmentLoadOp::Load) if !needs_initial => AttachmentLoadOp::DontCare,
            Some(load_op) => load_op,
            None if needs_initial => AttachmentLoadOp::Load,
            None => AttachmentLoadOp::DontCare,
        };
        let last_attach_index = *pass_index.get(&last_pass)?;
        let has_later_use = usage
            .and_then(|usage| usage.last_pass)
            .and_then(|pass| pass_index.get(&pass))
            .is_some_and(|&index| index > last_attach_index);
        let is_output = self.outputs.contains(&resource);
        let needs_after = lifetime != ResourceLifetime::Transient || has_later_use || is_output;
        let store_op = if needs_after {
            AttachmentStoreOp::Store
        } else {
            AttachmentStoreOp::DontCare
        };
        let all_accesses_within_group = accesses
            .iter()
            .filter(|access| access.resource == resource)
            .all(|access| group.passes.contains(&access.pass));
        let all_attachment_accesses = accesses
            .iter()
            .filter(|access| access.resource == resource)
            .all(|access| is_attachment_or_resolve_access(access.access));
        let memoryless_candidate = lifetime == ResourceLifetime::Transient
            && !is_output
            && load_op != AttachmentLoadOp::Load
            && store_op == AttachmentStoreOp::DontCare
            && all_accesses_within_group
            && all_attachment_accesses;
        let (resolve_target, depth_resolve_mode, stencil_resolve_mode) = match resolve {
            Some((target, depth_mode, stencil_mode)) => (Some(target), depth_mode, stencil_mode),
            None => (
                None,
                DepthStencilResolveMode::SampleZero,
                DepthStencilResolveMode::SampleZero,
            ),
        };
        Some(RenderPassAttachmentLowering {
            resource,
            role,
            load_op,
            store_op,
            first_pass,
            last_pass,
            read_only: !any_write,
            resolve_target,
            depth_resolve_mode,
            stencil_resolve_mode,
            memoryless_candidate,
        })
    }

    fn pass_resolve_targets(&self, pass: &PassDesc) -> BTreeSet<ResourceId> {
        resolve_access_lists(pass).1.into_iter().collect()
    }

    fn pass_attachment_map(&self, pass: &PassDesc) -> Option<BTreeMap<ResourceId, AttachmentRole>> {
        let mut attachments = BTreeMap::new();
        let entries = pass
            .reads
            .iter()
            .enumerate()
            .map(|(index, resource)| (*resource, resolved_access(&pass.read_accesses[index])))
            .chain(pass.writes.iter().enumerate().map(|(index, resource)| {
                (*resource, resolved_access(&pass.write_accesses[index]))
            }));
        for (resource, access) in entries {
            if matches!(access, ResourceAccess::ResolveTarget) {
                continue;
            }
            let Some(role) = attachment_role(access) else {
                continue;
            };
            if !self.resources[resource.0 as usize].kind.is_texture() {
                return None;
            }
            match attachments.insert(resource, role) {
                Some(existing) if existing != role => return None,
                _ => {}
            }
        }
        Some(attachments)
    }

    fn merge_attachment_maps(
        &self,
        group: &BTreeMap<ResourceId, AttachmentRole>,
        candidate: &BTreeMap<ResourceId, AttachmentRole>,
        options: GraphCompileOptions,
    ) -> Option<BTreeMap<ResourceId, AttachmentRole>> {
        let mut union = group.clone();
        for (&resource, &role) in candidate {
            if let Some(&existing) = union.get(&resource) {
                match (existing, role) {
                    (AttachmentRole::Color, AttachmentRole::Input)
                    | (AttachmentRole::DepthStencil, AttachmentRole::Input) => {
                        // A color or depth/stencil attachment may be read as an
                        // input attachment in a later subpass while keeping its
                        // physical attachment slot.
                        continue;
                    }
                    _ if existing == role => {}
                    _ => return None,
                }
            }
            union.insert(resource, role);
        }
        let mut selected_samples: Option<u8> = None;
        let mut color_budget = 0u32;
        let mut color_attachments = 0u32;
        let mut depth_attachments = 0u32;
        for (&resource, &role) in &union {
            let desc = &self.resources[resource.0 as usize];
            let samples = selected_sample_count(desc);
            match selected_samples {
                None => selected_samples = Some(samples),
                Some(existing) if existing != samples => return None,
                Some(_) => {}
            }
            if role == AttachmentRole::DepthStencil {
                depth_attachments = depth_attachments.saturating_add(1);
                if depth_attachments > 1 {
                    return None;
                }
            }
            if role == AttachmentRole::Color {
                color_attachments = color_attachments.saturating_add(1);
                if color_attachments > options.max_color_attachments {
                    return None;
                }
                let bits = desc
                    .formats
                    .iter()
                    .map(|format| format.bytes_per_pixel().saturating_mul(8))
                    .max()
                    .unwrap_or(32);
                color_budget = color_budget.saturating_add(bits);
                if color_budget > options.color_attachment_budget_bits {
                    return None;
                }
            }
        }
        Some(union)
    }

    fn can_merge_render_pass(
        &self,
        pass_id: PassId,
        group_passes: &[PassId],
        attachments: &BTreeMap<ResourceId, AttachmentRole>,
        candidate: &BTreeMap<ResourceId, AttachmentRole>,
        barriers: &[ResourceBarrier],
        dependencies: &[DependencyEdge],
    ) -> bool {
        let pass = &self.passes[pass_id.0 as usize];
        for (index, resource) in pass.reads.iter().enumerate() {
            if attachments.contains_key(resource)
                && !is_attachment_or_resolve_access(resolved_access(&pass.read_accesses[index]))
            {
                return false;
            }
        }
        for (index, resource) in pass.writes.iter().enumerate() {
            if attachments.contains_key(resource)
                && !is_attachment_or_resolve_access(resolved_access(&pass.write_accesses[index]))
            {
                return false;
            }
        }
        // A resource that becomes an attachment in the merged group must keep
        // the same attachment role in every subpass. Reject groups where an
        // earlier subpass accesses a newly added attachment through a
        // non-attachment path (for example sampling it).
        for &group_pass in group_passes {
            if !self.pass_accesses_match_attachment_roles(group_pass, attachments) {
                return false;
            }
        }
        if !self.pass_accesses_match_attachment_roles(pass_id, attachments) {
            return false;
        }
        for barrier in barriers
            .iter()
            .filter(|barrier| barrier.before_pass == pass_id)
        {
            if !attachments.contains_key(&barrier.resource) {
                return false;
            }
        }
        for edge in dependencies.iter().filter(|edge| edge.to == pass_id) {
            if !group_passes.contains(&edge.from) {
                return false;
            }
            let resource = match edge.reason {
                DependencyReason::ReadAfterWrite { resource }
                | DependencyReason::WriteAfterRead { resource }
                | DependencyReason::WriteAfterWrite { resource } => resource,
                DependencyReason::FrameData { .. } | DependencyReason::Explicit => return false,
            };
            if !attachments.contains_key(&resource) || !candidate.contains_key(&resource) {
                return false;
            }
        }
        true
    }

    fn pass_accesses_match_attachment_roles(
        &self,
        pass_id: PassId,
        attachments: &BTreeMap<ResourceId, AttachmentRole>,
    ) -> bool {
        let pass = &self.passes[pass_id.0 as usize];
        let entries = pass
            .reads
            .iter()
            .enumerate()
            .map(|(index, resource)| (*resource, resolved_access(&pass.read_accesses[index])))
            .chain(pass.writes.iter().enumerate().map(|(index, resource)| {
                (*resource, resolved_access(&pass.write_accesses[index]))
            }));
        for (resource, access) in entries {
            if let Some(&role) = attachments.get(&resource) {
                if matches!(
                    access,
                    ResourceAccess::ResolveSource | ResourceAccess::ResolveTarget
                ) {
                    if matches!(role, AttachmentRole::Input) {
                        return false;
                    }
                    continue;
                }
                let Some(actual) = attachment_role(access) else {
                    return false;
                };
                let compatible = matches!(
                    (role, actual),
                    (AttachmentRole::Color, AttachmentRole::Color)
                        | (AttachmentRole::Color, AttachmentRole::Input)
                        | (AttachmentRole::Input, AttachmentRole::Input)
                        | (AttachmentRole::DepthStencil, AttachmentRole::DepthStencil)
                        | (AttachmentRole::DepthStencil, AttachmentRole::Input)
                );
                if !compatible {
                    return false;
                }
            }
        }
        true
    }

    fn assign_pass_queues(
        &self,
        ordered: &[PassId],
        options: GraphCompileOptions,
    ) -> (Vec<PassQueueAssignment>, BTreeMap<PassId, QueueKind>) {
        let mut assignments = Vec::with_capacity(ordered.len());
        let mut queue_of = BTreeMap::new();
        for &pass_id in ordered {
            let preference = self.passes[pass_id.0 as usize].queue_preference;
            let (queue, fallback_applied) = match preference {
                QueuePreference::Graphics => (QueueKind::Graphics, false),
                QueuePreference::Compute => {
                    if options.supports_compute_queue {
                        (QueueKind::Compute, false)
                    } else {
                        (QueueKind::Graphics, true)
                    }
                }
                QueuePreference::Transfer => {
                    if options.supports_transfer_queue {
                        (QueueKind::Transfer, false)
                    } else {
                        (QueueKind::Graphics, true)
                    }
                }
                QueuePreference::AsyncCompute => {
                    if options.supports_async_compute && options.supports_compute_queue {
                        (QueueKind::Compute, false)
                    } else {
                        (QueueKind::Graphics, true)
                    }
                }
            };
            assignments.push(PassQueueAssignment {
                pass: pass_id,
                requested: preference,
                queue,
                fallback_applied,
            });
            queue_of.insert(pass_id, queue);
        }
        (assignments, queue_of)
    }

    fn plan_queue_synchronizations(
        &self,
        dependencies: &[DependencyEdge],
        queue_of: &BTreeMap<PassId, QueueKind>,
    ) -> Vec<QueueSynchronization> {
        let mut syncs = Vec::new();
        for edge in dependencies {
            let Some(&from_queue) = queue_of.get(&edge.from) else {
                continue;
            };
            let Some(&to_queue) = queue_of.get(&edge.to) else {
                continue;
            };
            if from_queue == to_queue {
                continue;
            }
            syncs.push(QueueSynchronization {
                from_pass: edge.from,
                from_queue,
                to_pass: edge.to,
                to_queue,
                reason: edge.reason,
            });
        }
        syncs
    }

    fn plan_aliases(
        &self,
        lifetimes: &[ResourceLifetimeRange],
        accesses: &[PassAccess],
        queue_of: &BTreeMap<PassId, QueueKind>,
    ) -> (Vec<AliasSlot>, Vec<AliasBarrier>) {
        let mut eligible: Vec<(&ResourceLifetimeRange, QueueKind)> = lifetimes
            .iter()
            .filter(|lifetime| self.resource_alias_eligible(lifetime.resource, accesses))
            .filter_map(|lifetime| {
                resource_queue(lifetime.resource, accesses, queue_of).map(|queue| (lifetime, queue))
            })
            .collect();
        eligible.sort_by_key(|(lifetime, _)| {
            (lifetime.first_index, lifetime.last_index, lifetime.resource)
        });
        let mut slots: Vec<SlotBuild> = Vec::new();
        let mut barriers = Vec::new();
        for (lifetime, queue) in eligible {
            let desc = &self.resources[lifetime.resource.0 as usize];
            let mut assigned = None;
            for (slot_index, slot) in slots.iter_mut().enumerate() {
                if slot.end_index >= lifetime.first_index || slot.queue != queue {
                    continue;
                }
                let Some((formats, samples)) = compatible_slot_contract(slot, desc) else {
                    continue;
                };
                let previous = *slot
                    .resources
                    .last()
                    .expect("alias slot always contains a resource");
                barriers.push(AliasBarrier {
                    before_pass: lifetime.first_pass,
                    slot: slot_index as u32,
                    previous,
                    next: lifetime.resource,
                });
                slot.formats = formats;
                slot.samples = samples;
                slot.resources.push(lifetime.resource);
                slot.end_index = lifetime.last_index;
                assigned = Some(slot_index);
                break;
            }
            if assigned.is_none() {
                slots.push(SlotBuild {
                    kind: desc.kind,
                    size: desc.size,
                    formats: if desc.formats.is_empty() {
                        None
                    } else {
                        Some(desc.formats.clone())
                    },
                    samples: effective_sample_counts(desc),
                    queue,
                    end_index: lifetime.last_index,
                    resources: vec![lifetime.resource],
                });
            }
        }
        barriers.sort_by_key(|barrier| (barrier.before_pass, barrier.slot, barrier.next));
        let alias_slots = slots
            .into_iter()
            .enumerate()
            .map(|(index, slot)| AliasSlot {
                index: index as u32,
                resources: slot.resources,
            })
            .collect();
        (alias_slots, barriers)
    }

    fn resource_alias_eligible(&self, resource: ResourceId, accesses: &[PassAccess]) -> bool {
        let desc = &self.resources[resource.0 as usize];
        if desc.lifetime != ResourceLifetime::Transient
            || !desc.flags.contains(ResourceFlags::ALIASABLE)
            || desc.flags.contains(ResourceFlags::READBACK)
            || desc.flags.contains(ResourceFlags::MEMORYLESS)
        {
            return false;
        }
        !accesses
            .iter()
            .filter(|entry| entry.resource == resource)
            .any(|entry| entry.access.is_storage())
    }

    fn collect_accesses(&self, ordered: &[PassId]) -> Vec<PassAccess> {
        let mut accesses = Vec::new();
        for &pass_id in ordered {
            let pass = &self.passes[pass_id.0 as usize];
            for (index, &resource) in pass.reads.iter().enumerate() {
                let access = resolved_access(&pass.read_accesses[index]);
                accesses.push(PassAccess {
                    pass: pass_id,
                    resource,
                    access,
                    is_write: access.writes(),
                });
            }
            for (index, &resource) in pass.writes.iter().enumerate() {
                let access = resolved_access(&pass.write_accesses[index]);
                accesses.push(PassAccess {
                    pass: pass_id,
                    resource,
                    access,
                    is_write: access.writes(),
                });
            }
        }
        accesses
    }

    fn plan_barriers(&self, ordered: &[PassId]) -> Vec<ResourceBarrier> {
        struct Track {
            state: ResourceState,
            was_write: bool,
            has_previous: bool,
        }
        let mut tracks: Vec<Track> = self
            .resources
            .iter()
            .map(|desc| Track {
                state: desc.initial_state,
                was_write: false,
                has_previous: false,
            })
            .collect();
        let mut barriers = Vec::new();
        for &pass_id in ordered {
            let pass = &self.passes[pass_id.0 as usize];
            let pass_resources: BTreeSet<ResourceId> = pass
                .reads
                .iter()
                .copied()
                .chain(pass.writes.iter().copied())
                .collect();
            for resource in pass_resources {
                let write_access = pass
                    .writes
                    .iter()
                    .position(|candidate| *candidate == resource)
                    .map(|index| resolved_access(&pass.write_accesses[index]));
                let read_access = pass
                    .reads
                    .iter()
                    .position(|candidate| *candidate == resource)
                    .map(|index| resolved_access(&pass.read_accesses[index]));
                let (access, is_write) = match write_access {
                    Some(access) => (access, true),
                    None => (
                        read_access.expect("resource is either read or written by the pass"),
                        false,
                    ),
                };
                let is_write = is_write || access.writes();
                let target_state = state_for_pass_access(pass.kind, access);
                let track = &mut tracks[resource.0 as usize];
                let needs_barrier = if track.has_previous {
                    target_state != track.state || is_write || track.was_write
                } else {
                    target_state != track.state
                };
                if needs_barrier {
                    let reason = if !track.has_previous {
                        BarrierReason::InitialTransition
                    } else if track.was_write && is_write {
                        BarrierReason::WriteAfterWrite
                    } else if track.was_write {
                        BarrierReason::ReadAfterWrite
                    } else if is_write {
                        BarrierReason::WriteAfterRead
                    } else {
                        BarrierReason::StateTransition
                    };
                    barriers.push(ResourceBarrier {
                        before_pass: pass_id,
                        resource,
                        before: track.state,
                        after: target_state,
                        reason,
                    });
                }
                track.state = target_state;
                track.was_write = is_write;
                track.has_previous = true;
            }
        }
        barriers
    }

    fn pass_writes_resource(&self, pass_id: PassId, resource: ResourceId) -> bool {
        let pass = &self.passes[pass_id.0 as usize];
        pass.writes.contains(&resource)
            || pass.reads.iter().enumerate().any(|(index, candidate)| {
                *candidate == resource && resolved_access(&pass.read_accesses[index]).writes()
            })
    }

    fn compute_kept_passes(
        &self,
        edges: &[DependencyEdge],
    ) -> Result<BTreeSet<PassId>, GraphError> {
        let mut roots = BTreeSet::new();
        let mut has_any_root_rule = !self.outputs.is_empty();
        for (index, pass) in self.passes.iter().enumerate() {
            let pass_id = PassId(index as u32);
            if pass.side_effect {
                roots.insert(pass_id);
                has_any_root_rule = true;
            }
            let writes_persistent_state =
                pass.writes.iter().chain(pass.reads.iter()).any(|resource| {
                    if !self.pass_writes_resource(pass_id, *resource) {
                        return false;
                    }
                    let lifetime = self.resources[resource.0 as usize].lifetime;
                    matches!(
                        lifetime,
                        ResourceLifetime::Persistent | ResourceLifetime::History
                    )
                });
            let writes_output = pass.writes.iter().chain(pass.reads.iter()).any(|resource| {
                self.pass_writes_resource(pass_id, *resource) && self.outputs.contains(resource)
            });
            if writes_persistent_state || writes_output {
                roots.insert(pass_id);
                has_any_root_rule = true;
            }
        }
        for &output in &self.outputs {
            let produced = (0..self.passes.len())
                .map(|index| PassId(index as u32))
                .any(|pass_id| self.pass_writes_resource(pass_id, output));
            if !produced {
                return Err(GraphError::MissingOutputProducer(output));
            }
        }
        if !has_any_root_rule {
            return Ok((0..self.passes.len())
                .map(|index| PassId(index as u32))
                .collect());
        }
        let mut incoming: BTreeMap<PassId, Vec<PassId>> = BTreeMap::new();
        for edge in edges {
            incoming.entry(edge.to).or_default().push(edge.from);
        }
        let mut keep = BTreeSet::new();
        let mut queue: VecDeque<PassId> = roots.iter().copied().collect();
        while let Some(pass) = queue.pop_front() {
            if !keep.insert(pass) {
                continue;
            }
            if let Some(producers) = incoming.get(&pass) {
                for &producer in producers {
                    if !keep.contains(&producer) {
                        queue.push_back(producer);
                    }
                }
            }
        }
        Ok(keep)
    }
}

fn align_up(value: u64, align: u64) -> Result<u64, GraphError> {
    debug_assert!(align.is_power_of_two());
    value
        .checked_add(align - 1)
        .map(|shifted| shifted & !(align - 1))
        .ok_or_else(|| {
            GraphError::InvalidFrameDataLayout("aligned offset overflows u64".to_string())
        })
}

fn scale_dimension(value: u32, numerator: u32, denominator: u32) -> Result<u32, GraphError> {
    if value == 0 || numerator == 0 || denominator == 0 {
        return Err(GraphError::InvalidResolution(format!(
            "cannot scale extent {value} by {numerator}/{denominator}"
        )));
    }
    let scaled = u64::from(value)
        .checked_mul(u64::from(numerator))
        .ok_or_else(|| {
            GraphError::InvalidResolution("scaled extent multiplication overflows u64".to_string())
        })?;
    let rounded = scaled
        .checked_add(u64::from(denominator) - 1)
        .ok_or_else(|| {
            GraphError::InvalidResolution("scaled extent rounding overflows u64".to_string())
        })?
        / u64::from(denominator);
    u32::try_from(rounded.max(1)).map_err(|_| {
        GraphError::InvalidResolution(format!(
            "scaled extent {rounded} exceeds the u32 extent range"
        ))
    })
}

/// Role of an attachment resource within a render pass group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttachmentRole {
    Color,
    DepthStencil,
    Input,
}

fn attachment_role(access: ResourceAccess) -> Option<AttachmentRole> {
    match access {
        ResourceAccess::ColorAttachmentWrite { .. } => Some(AttachmentRole::Color),
        ResourceAccess::DepthStencilAttachmentWrite { .. } | ResourceAccess::DepthStencilRead => {
            Some(AttachmentRole::DepthStencil)
        }
        ResourceAccess::InputAttachmentRead => Some(AttachmentRole::Input),
        _ => None,
    }
}

fn is_attachment_or_resolve_access(access: ResourceAccess) -> bool {
    attachment_role(access).is_some()
        || matches!(
            access,
            ResourceAccess::ResolveSource | ResourceAccess::ResolveTarget
        )
}

fn resolve_access_lists(pass: &PassDesc) -> (Vec<ResourceId>, Vec<ResourceId>) {
    let sources = pass
        .reads
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            matches!(
                resolved_access(&pass.read_accesses[*index]),
                ResourceAccess::ResolveSource
            )
        })
        .map(|(_, &resource)| resource)
        .collect();
    let targets = pass
        .writes
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            matches!(
                resolved_access(&pass.write_accesses[*index]),
                ResourceAccess::ResolveTarget
            )
        })
        .map(|(_, &resource)| resource)
        .collect();
    (sources, targets)
}

fn pass_blocks_render_pass_merge(
    pass: &PassDesc,
    attachments: &BTreeMap<ResourceId, AttachmentRole>,
) -> bool {
    let entries =
        pass.reads
            .iter()
            .enumerate()
            .map(|(index, resource)| (*resource, resolved_access(&pass.read_accesses[index])))
            .chain(pass.writes.iter().enumerate().map(|(index, resource)| {
                (*resource, resolved_access(&pass.write_accesses[index]))
            }));
    for (resource, access) in entries {
        if access.is_storage()
            || matches!(
                access,
                ResourceAccess::HostReadback
                    | ResourceAccess::CopySource
                    | ResourceAccess::CopyTarget
                    | ResourceAccess::Clear
            )
        {
            return true;
        }
        if attachments.contains_key(&resource) && !is_attachment_or_resolve_access(access) {
            return true;
        }
    }
    false
}

struct SlotBuild {
    kind: ResourceKind,
    size: SizeExpr,
    formats: Option<Vec<TextureFormat>>,
    samples: Vec<u8>,
    queue: QueueKind,
    end_index: usize,
    resources: Vec<ResourceId>,
}

fn resource_queue(
    resource: ResourceId,
    accesses: &[PassAccess],
    queue_of: &BTreeMap<PassId, QueueKind>,
) -> Option<QueueKind> {
    let mut queue = None;
    for entry in accesses.iter().filter(|entry| entry.resource == resource) {
        let entry_queue = *queue_of.get(&entry.pass)?;
        match queue {
            None => queue = Some(entry_queue),
            Some(existing) if existing == entry_queue => {}
            Some(_) => return None,
        }
    }
    queue
}

fn effective_sample_counts(desc: &ResourceDesc) -> Vec<u8> {
    if desc.sample_counts.is_empty() {
        vec![1]
    } else {
        desc.sample_counts.clone()
    }
}

fn selected_sample_count(desc: &ResourceDesc) -> u8 {
    desc.sample_counts.first().copied().unwrap_or(1)
}

fn compatible_slot_contract(
    slot: &SlotBuild,
    desc: &ResourceDesc,
) -> Option<(Option<Vec<TextureFormat>>, Vec<u8>)> {
    if slot.kind != desc.kind || slot.size != desc.size {
        return None;
    }
    let formats = match &slot.formats {
        None => {
            if desc.formats.is_empty() {
                None
            } else {
                Some(desc.formats.clone())
            }
        }
        Some(current) => {
            if desc.formats.is_empty() {
                Some(current.clone())
            } else {
                let intersection: Vec<TextureFormat> = current
                    .iter()
                    .copied()
                    .filter(|format| desc.formats.contains(format))
                    .collect();
                if intersection.is_empty() {
                    return None;
                }
                Some(intersection)
            }
        }
    };
    let requested_samples = effective_sample_counts(desc);
    let samples: Vec<u8> = slot
        .samples
        .iter()
        .copied()
        .filter(|samples| requested_samples.contains(samples))
        .collect();
    if samples.is_empty() {
        return None;
    }
    Some((formats, samples))
}

fn format_resource_size(size: ResourceSize) -> String {
    match size {
        ResourceSize::Unspecified => "Unspecified".to_string(),
        ResourceSize::BufferBytes(bytes) => format!("BufferBytes({bytes})"),
        ResourceSize::TextureExtent(extent) => {
            format!(
                "TextureExtent({}x{}x{})",
                extent.width, extent.height, extent.depth
            )
        }
    }
}

fn resolved_access(spec: &AccessSpec) -> ResourceAccess {
    match spec {
        AccessSpec::Explicit(access) => *access,
        AccessSpec::Default => {
            unreachable!("pass access defaults are resolved when the pass is added")
        }
    }
}

fn state_for_pass_access(pass_kind: PassKind, access: ResourceAccess) -> ResourceState {
    match (pass_kind, access) {
        // A transfer-pass resolve consumes/produces the same layouts as
        // `vkCmdResolveImage` / transfer copies; graphics resolve is an inline
        // attachment operation and keeps color-attachment layouts.
        (PassKind::Transfer, ResourceAccess::ResolveSource) => ResourceState::CopySource,
        (PassKind::Transfer, ResourceAccess::ResolveTarget) => ResourceState::CopyTarget,
        _ => access.state(),
    }
}

fn default_read_access(pass_kind: PassKind, resource_kind: ResourceKind) -> ResourceAccess {
    match pass_kind {
        PassKind::Transfer => ResourceAccess::CopySource,
        PassKind::Graphics | PassKind::Compute => match resource_kind {
            ResourceKind::AccelerationStructure => ResourceAccess::AccelerationStructureRead,
            ResourceKind::IndirectArgs | ResourceKind::IndirectCount => {
                ResourceAccess::IndirectRead
            }
            ResourceKind::StorageBuffer | ResourceKind::VisibilityBuffer => {
                ResourceAccess::StorageRead
            }
            kind if kind.is_buffer() => ResourceAccess::UniformRead,
            _ => ResourceAccess::SampledRead,
        },
    }
}

fn default_write_access(pass_kind: PassKind, resource_kind: ResourceKind) -> ResourceAccess {
    match pass_kind {
        PassKind::Transfer => ResourceAccess::CopyTarget,
        PassKind::Compute => ResourceAccess::StorageWrite,
        PassKind::Graphics => {
            if resource_kind.is_texture() {
                ResourceAccess::ColorAttachmentWrite {
                    load: AttachmentLoadOp::Load,
                    store: AttachmentStoreOp::Store,
                }
            } else {
                ResourceAccess::StorageWrite
            }
        }
    }
}

fn access_allowed_for_pass_kind(pass_kind: PassKind, access: ResourceAccess) -> bool {
    match pass_kind {
        PassKind::Transfer => matches!(
            access,
            ResourceAccess::CopySource
                | ResourceAccess::CopyTarget
                | ResourceAccess::Clear
                | ResourceAccess::ResolveSource
                | ResourceAccess::ResolveTarget
                | ResourceAccess::HostReadback
                | ResourceAccess::Present
        ),
        PassKind::Graphics => !matches!(
            access,
            ResourceAccess::CopySource
                | ResourceAccess::CopyTarget
                | ResourceAccess::Clear
                | ResourceAccess::HostReadback
        ),
        PassKind::Compute => matches!(
            access,
            ResourceAccess::SampledRead
                | ResourceAccess::UniformRead
                | ResourceAccess::StorageRead
                | ResourceAccess::StorageWrite
                | ResourceAccess::StorageReadWrite
                | ResourceAccess::IndirectRead
                | ResourceAccess::AccelerationStructureRead
                | ResourceAccess::AccelerationStructureBuild
        ),
    }
}

fn validate_declared_access(
    pass: PassId,
    pass_kind: PassKind,
    resource: ResourceId,
    desc: &ResourceDesc,
    access: ResourceAccess,
    list_is_writes: bool,
) -> Result<(), GraphError> {
    let invalid = |message: String| GraphError::InvalidAccess {
        pass,
        resource,
        message,
    };
    if list_is_writes {
        if !access.writes() {
            return Err(invalid(format!(
                "write declaration uses read-only access {access:?}"
            )));
        }
    } else if !access.reads() {
        return Err(invalid(format!(
            "read declaration uses non-reading access {access:?}"
        )));
    }
    if !access_allowed_for_pass_kind(pass_kind, access) {
        return Err(invalid(format!(
            "{pass_kind:?} pass cannot declare access {access:?}"
        )));
    }
    if desc.flags.contains(ResourceFlags::MEMORYLESS) {
        let allowed = match access {
            ResourceAccess::ColorAttachmentWrite { load, store }
            | ResourceAccess::DepthStencilAttachmentWrite { load, store } => {
                load != AttachmentLoadOp::Load && store != AttachmentStoreOp::Store
            }
            ResourceAccess::Clear
            | ResourceAccess::ResolveSource
            | ResourceAccess::ResolveTarget => true,
            _ => false,
        };
        if !allowed {
            return Err(invalid(format!(
                "MEMORYLESS resource does not permit access {access:?}"
            )));
        }
    }

    if desc.kind.is_texture() {
        if matches!(
            access,
            ResourceAccess::UniformRead
                | ResourceAccess::VertexRead
                | ResourceAccess::IndexRead
                | ResourceAccess::IndirectRead
                | ResourceAccess::AccelerationStructureRead
                | ResourceAccess::AccelerationStructureBuild
        ) {
            return Err(invalid(format!(
                "texture resource cannot use buffer access {access:?}"
            )));
        }
        let selected_format = desc.formats.first().copied();
        if matches!(access, ResourceAccess::ColorAttachmentWrite { .. })
            && selected_format.is_some_and(TextureFormat::is_depth_stencil)
        {
            return Err(invalid(format!(
                "access {access:?} requires the selected texture format to be a color format"
            )));
        }
        if matches!(
            access,
            ResourceAccess::DepthStencilAttachmentWrite { .. } | ResourceAccess::DepthStencilRead
        ) && selected_format.is_some_and(|format| !format.is_depth_stencil())
        {
            return Err(invalid(format!(
                "access {access:?} requires the selected texture format to be a depth/stencil format"
            )));
        }
    } else if desc.kind.is_buffer() {
        if matches!(
            access,
            ResourceAccess::SampledRead
                | ResourceAccess::InputAttachmentRead
                | ResourceAccess::ColorAttachmentWrite { .. }
                | ResourceAccess::DepthStencilAttachmentWrite { .. }
                | ResourceAccess::DepthStencilRead
                | ResourceAccess::ResolveSource
                | ResourceAccess::ResolveTarget
                | ResourceAccess::Present
                | ResourceAccess::AccelerationStructureRead
                | ResourceAccess::AccelerationStructureBuild
        ) {
            return Err(invalid(format!(
                "buffer resource cannot use texture access {access:?}"
            )));
        }
    } else if !matches!(
        access,
        ResourceAccess::AccelerationStructureRead | ResourceAccess::AccelerationStructureBuild
    ) {
        return Err(invalid(format!(
            "acceleration structure resource cannot use access {access:?}"
        )));
    }
    Ok(())
}

fn push_edge(
    edges: &mut Vec<DependencyEdge>,
    seen: &mut BTreeSet<(PassId, PassId, DependencyReason)>,
    edge: DependencyEdge,
) {
    if seen.insert((edge.from, edge.to, edge.reason)) {
        edges.push(edge);
    }
}

fn topological_order(
    passes: &[PassId],
    edges: &[DependencyEdge],
) -> Result<Vec<PassId>, GraphError> {
    let pass_set: BTreeSet<PassId> = passes.iter().copied().collect();
    let mut adjacency: BTreeMap<PassId, BTreeSet<PassId>> = BTreeMap::new();
    let mut indegree: BTreeMap<PassId, usize> = passes.iter().map(|&pass| (pass, 0)).collect();
    for edge in edges {
        if !pass_set.contains(&edge.from) || !pass_set.contains(&edge.to) {
            continue;
        }
        if adjacency.entry(edge.from).or_default().insert(edge.to) {
            *indegree.get_mut(&edge.to).expect("pass is present") += 1;
        }
    }
    let mut ready: BTreeSet<PassId> = passes
        .iter()
        .copied()
        .filter(|pass| indegree.get(pass) == Some(&0))
        .collect();
    let mut order = Vec::with_capacity(passes.len());
    while let Some(&next) = ready.iter().next() {
        ready.remove(&next);
        order.push(next);
        if let Some(targets) = adjacency.get(&next) {
            for &target in targets {
                let degree = indegree.get_mut(&target).expect("target pass is present");
                *degree -= 1;
                if *degree == 0 {
                    ready.insert(target);
                }
            }
        }
    }
    if order.len() != passes.len() {
        let remaining: Vec<PassId> = passes
            .iter()
            .copied()
            .filter(|pass| !order.contains(pass))
            .collect();
        return Err(GraphError::DependencyCycle(remaining));
    }
    Ok(order)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct FormatRequirements {
    sampled: bool,
    storage: bool,
    color: bool,
    depth: bool,
    input: bool,
    resolve_source: bool,
    resolve_target: bool,
    transfer_src: bool,
    transfer_dst: bool,
}

impl FormatRequirements {
    fn add_access(&mut self, access: ResourceAccess) {
        match access {
            ResourceAccess::SampledRead => self.sampled = true,
            ResourceAccess::DepthStencilRead => {
                self.sampled = true;
                self.depth = true;
            }
            ResourceAccess::InputAttachmentRead => {
                self.input = true;
            }
            ResourceAccess::StorageRead
            | ResourceAccess::StorageWrite
            | ResourceAccess::StorageReadWrite => self.storage = true,
            ResourceAccess::ColorAttachmentWrite { .. } => self.color = true,
            ResourceAccess::DepthStencilAttachmentWrite { .. } => self.depth = true,
            ResourceAccess::ResolveSource => {
                self.resolve_source = true;
            }
            ResourceAccess::ResolveTarget => {
                self.resolve_target = true;
            }
            ResourceAccess::CopySource | ResourceAccess::HostReadback => self.transfer_src = true,
            ResourceAccess::CopyTarget | ResourceAccess::Clear => self.transfer_dst = true,
            _ => {}
        }
    }

    fn supported_by(self, format: TextureFormat, features: resonate_rhi::FormatFeatures) -> bool {
        if self.depth && !format.is_depth_stencil() {
            return false;
        }
        if self.color && format.is_depth_stencil() {
            return false;
        }
        let resolve_attachment = if self.resolve_source || self.resolve_target {
            if format.is_depth_stencil() {
                features.depth_stencil_attachment
            } else {
                features.color_attachment
            }
        } else {
            true
        };
        resolve_attachment
            && (!self.sampled || features.sampled)
            && (!self.storage || features.storage)
            && (!self.color || features.color_attachment)
            && (!self.depth || features.depth_stencil_attachment)
            && (!self.input || features.input_attachment)
            && (!self.transfer_src || features.transfer_src)
            && (!self.transfer_dst || features.transfer_dst)
    }
}

fn select_format_and_samples(
    desc: &ResourceDesc,
    requirements: FormatRequirements,
    caps: &resonate_rhi::DeviceCaps,
) -> Result<(Option<TextureFormat>, u8), GraphError> {
    let sample_candidates: Vec<u8> = if desc.sample_counts.is_empty() {
        vec![1]
    } else {
        desc.sample_counts.clone()
    };
    if desc.formats.is_empty() {
        return Ok((None, sample_candidates.first().copied().unwrap_or(1)));
    }
    for &format in &desc.formats {
        let features = caps.format_features.get(format);
        if !requirements.supported_by(format, features) {
            continue;
        }
        for &sample_count in &sample_candidates {
            let sample_supported = sample_count == 1
                || resonate_rhi::SampleCounts::from_sample_count(sample_count)
                    .is_some_and(|flag| features.sample_counts.contains(flag));
            if sample_supported {
                return Ok((Some(format), sample_count));
            }
        }
    }
    Err(GraphError::InvalidResolution(format!(
        "texture resource '{}' has no candidate format and sample count supported by device capabilities",
        desc.name
    )))
}
