//! Shader modules, binding layouts, samplers, binding sets, and pipelines.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::BitOr;

use crate::device::Device;
use crate::error::RhiError;
use crate::handles::{
    BindingLayoutHandle, BindingSetHandle, BufferHandle, ComputePipelineHandle,
    GraphicsPipelineHandle, PipelineCacheHandle, PipelineLayoutHandle, RenderPassHandle,
    SamplerHandle, ShaderModuleHandle, TextureViewHandle,
};
use crate::state::{
    BindingLayoutResource, BindingSetResource, ComputePipelineResource, DeviceState,
    GraphicsPipelineResource, PipelineCacheResource, PipelineLayoutResource, SamplerResource,
    ShaderModuleResource,
};
use crate::types::{
    BufferUsage, CommandListState, DeviceCaps, RecordedCommand, Rect2D, RenderPassDesc,
    TextureAspect, TextureFormat, TextureUsage, TextureViewType, Viewport,
};

/// Shader pipeline stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShaderStage {
    Vertex,
    Fragment,
    Compute,
}

/// Bit mask of shader stages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ShaderStageFlags(u32);

impl ShaderStageFlags {
    pub const NONE: Self = Self(0);
    pub const VERTEX: Self = Self(1 << 0);
    pub const FRAGMENT: Self = Self(1 << 1);
    pub const COMPUTE: Self = Self(1 << 2);
    pub const ALL_GRAPHICS: Self = Self(Self::VERTEX.0 | Self::FRAGMENT.0);
    pub const ALL: Self = Self(Self::ALL_GRAPHICS.0 | Self::COMPUTE.0);

    pub const fn from_stage(stage: ShaderStage) -> Self {
        match stage {
            ShaderStage::Vertex => Self::VERTEX,
            ShaderStage::Fragment => Self::FRAGMENT,
            ShaderStage::Compute => Self::COMPUTE,
        }
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOr for ShaderStageFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Compiled shader module description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShaderModuleDesc {
    pub entry_point: String,
    pub stage: ShaderStage,
    /// Offline-compiled backend artifact; this layer validates metadata only.
    pub code: Vec<u8>,
    /// Optional compute workgroup size declared by reflection.
    pub workgroup_size: Option<[u32; 3]>,
}

impl ShaderModuleDesc {
    pub fn new(
        entry_point: impl Into<String>,
        stage: ShaderStage,
        code: impl Into<Vec<u8>>,
    ) -> Self {
        Self {
            entry_point: entry_point.into(),
            stage,
            code: code.into(),
            workgroup_size: None,
        }
    }

    pub fn with_workgroup_size(mut self, size: [u32; 3]) -> Self {
        self.workgroup_size = Some(size);
        self
    }
}

/// Descriptor binding resource class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindingType {
    UniformBuffer,
    StorageBuffer,
    SampledTexture,
    StorageTexture,
    Sampler,
    CombinedImageSampler,
    InputAttachment,
}

/// One descriptor binding declaration inside a physical binding group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BindingDesc {
    /// Physical group index `0..4` (Global/Bindless, FrameView, Pass, MaterialDraw).
    pub group: u32,
    /// Binding number within the group.
    pub binding: u32,
    pub kind: BindingType,
    pub stages: ShaderStageFlags,
    /// Descriptor array length, at least one.
    pub count: u32,
    /// Dynamic offset binding (buffer bindings with a single descriptor only).
    pub dynamic_offset: bool,
    /// Descriptor array entries may remain unbound (requires bindless/descriptor
    /// indexing support; used for sparse bindless tables).
    pub partially_bound: bool,
}

impl BindingDesc {
    pub const fn new(
        group: u32,
        binding: u32,
        kind: BindingType,
        stages: ShaderStageFlags,
    ) -> Self {
        Self {
            group,
            binding,
            kind,
            stages,
            count: 1,
            dynamic_offset: false,
            partially_bound: false,
        }
    }

    pub const fn with_count(mut self, count: u32) -> Self {
        self.count = count;
        self
    }

    pub const fn with_dynamic_offset(mut self, dynamic_offset: bool) -> Self {
        self.dynamic_offset = dynamic_offset;
        self
    }

    pub const fn with_partially_bound(mut self, partially_bound: bool) -> Self {
        self.partially_bound = partially_bound;
        self
    }
}

/// Binding layout for the four physical binding groups.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BindingLayoutDesc {
    pub bindings: Vec<BindingDesc>,
}

impl BindingLayoutDesc {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_binding(mut self, binding: BindingDesc) -> Self {
        self.bindings.push(binding);
        self
    }
}

/// Push constant range in a pipeline layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PushConstantRange {
    pub stages: ShaderStageFlags,
    pub offset: u32,
    pub size: u32,
}

/// Pipeline layout combining a binding layout and push constant ranges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineLayoutDesc {
    pub binding_layout: BindingLayoutHandle,
    pub push_constant_ranges: Vec<PushConstantRange>,
}

impl PipelineLayoutDesc {
    pub fn new(binding_layout: BindingLayoutHandle) -> Self {
        Self {
            binding_layout,
            push_constant_ranges: Vec::new(),
        }
    }

    pub fn with_push_constant_range(mut self, range: PushConstantRange) -> Self {
        self.push_constant_ranges.push(range);
        self
    }
}

/// Texture filtering mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FilterMode {
    Nearest,
    Linear,
}

/// Texture address mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressMode {
    ClampToEdge,
    Repeat,
    MirrorRepeat,
    ClampToBorder,
}

/// Border color used with [`AddressMode::ClampToBorder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BorderColor {
    TransparentBlack,
    OpaqueBlack,
    OpaqueWhite,
}

/// Depth/stencil comparison operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompareOp {
    Never,
    Less,
    Equal,
    LessOrEqual,
    Greater,
    NotEqual,
    GreaterOrEqual,
    Always,
}

/// Sampler creation description.
#[derive(Debug, Clone, PartialEq)]
pub struct SamplerDesc {
    pub mag_filter: FilterMode,
    pub min_filter: FilterMode,
    pub mipmap_filter: FilterMode,
    pub address_u: AddressMode,
    pub address_v: AddressMode,
    pub address_w: AddressMode,
    pub compare: Option<CompareOp>,
    pub border_color: BorderColor,
    pub max_anisotropy: u8,
    pub lod_min_clamp: f32,
    pub lod_max_clamp: f32,
}

impl Default for SamplerDesc {
    fn default() -> Self {
        Self {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            address_u: AddressMode::ClampToEdge,
            address_v: AddressMode::ClampToEdge,
            address_w: AddressMode::ClampToEdge,
            compare: None,
            border_color: BorderColor::TransparentBlack,
            max_anisotropy: 1,
            lod_min_clamp: 0.0,
            lod_max_clamp: 32.0,
        }
    }
}

/// Resource written into a binding set slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindingResource {
    Buffer {
        buffer: BufferHandle,
        offset: u64,
        size: u64,
    },
    TextureView(TextureViewHandle),
    Sampler(SamplerHandle),
    CombinedImageSampler {
        view: TextureViewHandle,
        sampler: SamplerHandle,
    },
}

impl BindingResource {
    pub(crate) fn references_buffer(self, handle: BufferHandle) -> bool {
        matches!(self, Self::Buffer { buffer, .. } if buffer == handle)
    }

    pub(crate) fn references_view(self, handle: TextureViewHandle) -> bool {
        match self {
            Self::TextureView(view) | Self::CombinedImageSampler { view, .. } => view == handle,
            Self::Buffer { .. } | Self::Sampler(_) => false,
        }
    }

    fn references_sampler(self, handle: SamplerHandle) -> bool {
        match self {
            Self::Sampler(sampler) | Self::CombinedImageSampler { sampler, .. } => {
                sampler == handle
            }
            Self::Buffer { .. } | Self::TextureView(_) => false,
        }
    }
}

/// Single binding set update operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BindingSetWrite {
    pub group: u32,
    pub binding: u32,
    pub array_index: u32,
    pub resource: BindingResource,
}

impl BindingSetWrite {
    pub const fn new(
        group: u32,
        binding: u32,
        array_index: u32,
        resource: BindingResource,
    ) -> Self {
        Self {
            group,
            binding,
            array_index,
            resource,
        }
    }
}

/// Vertex attribute scalar/vector format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VertexFormat {
    Float32,
    Float32x2,
    Float32x3,
    Float32x4,
    Uint32,
    Uint32x2,
    Uint32x3,
    Uint32x4,
    Uint8x4,
    Uint16x2,
    Uint16x4,
}

impl VertexFormat {
    pub const fn byte_size(self) -> u32 {
        match self {
            Self::Float32 | Self::Uint32 | Self::Uint8x4 => 4,
            Self::Float32x2 | Self::Uint32x2 | Self::Uint16x2 => 8,
            Self::Float32x3 | Self::Uint32x3 => 12,
            Self::Float32x4 | Self::Uint32x4 | Self::Uint16x4 => 16,
        }
    }
}

/// Vertex input rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VertexStepMode {
    Vertex,
    Instance,
}

/// One vertex attribute inside a vertex buffer layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VertexAttribute {
    pub location: u32,
    pub format: VertexFormat,
    pub offset: u32,
}

/// Vertex buffer layout and attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VertexBufferLayout {
    pub stride: u32,
    pub step_mode: VertexStepMode,
    pub attributes: Vec<VertexAttribute>,
}

/// Primitive topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrimitiveTopology {
    PointList,
    LineList,
    LineStrip,
    TriangleList,
    TriangleStrip,
}

/// Face culling mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CullMode {
    None,
    Front,
    Back,
}

/// Winding order of front faces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrontFace {
    Ccw,
    Cw,
}

/// Polygon fill mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PolygonMode {
    Fill,
    Line,
}

/// Primitive assembly state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimitiveState {
    pub topology: PrimitiveTopology,
}

impl Default for PrimitiveState {
    fn default() -> Self {
        Self {
            topology: PrimitiveTopology::TriangleList,
        }
    }
}

/// Rasterization state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RasterizationState {
    pub cull_mode: CullMode,
    pub front_face: FrontFace,
    pub polygon_mode: PolygonMode,
}

impl Default for RasterizationState {
    fn default() -> Self {
        Self {
            cull_mode: CullMode::Back,
            front_face: FrontFace::Ccw,
            polygon_mode: PolygonMode::Fill,
        }
    }
}

/// Depth/stencil test and write state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepthStencilState {
    pub depth_test: bool,
    pub depth_write: bool,
    pub depth_compare: CompareOp,
}

impl Default for DepthStencilState {
    fn default() -> Self {
        Self {
            depth_test: false,
            depth_write: false,
            depth_compare: CompareOp::Less,
        }
    }
}

/// Multisample state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultisampleState {
    pub sample_count: u8,
    pub alpha_to_coverage: bool,
}

impl Default for MultisampleState {
    fn default() -> Self {
        Self {
            sample_count: 1,
            alpha_to_coverage: false,
        }
    }
}

/// Color write channel mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ColorWriteMask(u32);

impl ColorWriteMask {
    pub const RED: Self = Self(1 << 0);
    pub const GREEN: Self = Self(1 << 1);
    pub const BLUE: Self = Self(1 << 2);
    pub const ALPHA: Self = Self(1 << 3);
    pub const ALL: Self = Self(0xF);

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

impl Default for ColorWriteMask {
    fn default() -> Self {
        Self::ALL
    }
}

impl BitOr for ColorWriteMask {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Blend factor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlendFactor {
    Zero,
    One,
    SrcColor,
    OneMinusSrcColor,
    SrcAlpha,
    OneMinusSrcAlpha,
    DstColor,
    OneMinusDstColor,
    DstAlpha,
    OneMinusDstAlpha,
}

/// Blend operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlendOperation {
    Add,
    Subtract,
    ReverseSubtract,
    Min,
    Max,
}

/// Color/alpha blend component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlendComponent {
    pub src_factor: BlendFactor,
    pub dst_factor: BlendFactor,
    pub operation: BlendOperation,
}

impl BlendComponent {
    pub const REPLACE: Self = Self {
        src_factor: BlendFactor::One,
        dst_factor: BlendFactor::Zero,
        operation: BlendOperation::Add,
    };
}

/// Color and alpha blend state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlendState {
    pub color: BlendComponent,
    pub alpha: BlendComponent,
}

/// Color target state for a graphics pipeline attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorTargetState {
    pub format: TextureFormat,
    pub blend: Option<BlendState>,
    pub write_mask: ColorWriteMask,
}

impl ColorTargetState {
    pub fn new(format: TextureFormat) -> Self {
        Self {
            format,
            blend: None,
            write_mask: ColorWriteMask::ALL,
        }
    }
}

/// Dynamic states that may be changed while recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DynamicState {
    Viewport,
    Scissor,
    BlendConstants,
    StencilReference,
    DepthBounds,
    CullMode,
    FrontFace,
    PrimitiveTopology,
}

/// Graphics pipeline creation description.
#[derive(Debug, Clone, PartialEq)]
pub struct GraphicsPipelineDesc {
    pub layout: PipelineLayoutHandle,
    pub vertex_shader: ShaderModuleHandle,
    pub fragment_shader: Option<ShaderModuleHandle>,
    pub vertex_buffers: Vec<VertexBufferLayout>,
    pub primitive: PrimitiveState,
    pub rasterization: RasterizationState,
    pub depth_stencil: Option<DepthStencilState>,
    pub multisample: MultisampleState,
    pub color_targets: Vec<ColorTargetState>,
    pub render_pass: RenderPassHandle,
    pub subpass: u32,
    pub dynamic_states: Vec<DynamicState>,
    /// Static viewport used when [`DynamicState::Viewport`] is not enabled.
    pub viewport: Option<Viewport>,
    /// Static scissor rectangle used when [`DynamicState::Scissor`] is not enabled.
    pub scissor: Option<Rect2D>,
    /// Optional native pipeline cache used while compiling this pipeline.
    pub pipeline_cache: Option<PipelineCacheHandle>,
}

impl GraphicsPipelineDesc {
    pub fn new(
        layout: PipelineLayoutHandle,
        vertex_shader: ShaderModuleHandle,
        render_pass: RenderPassHandle,
    ) -> Self {
        Self {
            layout,
            vertex_shader,
            fragment_shader: None,
            vertex_buffers: Vec::new(),
            primitive: PrimitiveState::default(),
            rasterization: RasterizationState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            color_targets: Vec::new(),
            render_pass,
            subpass: 0,
            dynamic_states: Vec::new(),
            viewport: None,
            scissor: None,
            pipeline_cache: None,
        }
    }

    pub fn with_pipeline_cache(mut self, cache: PipelineCacheHandle) -> Self {
        self.pipeline_cache = Some(cache);
        self
    }
}

/// Initial data for a native pipeline cache.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PipelineCacheDesc {
    pub initial_data: Vec<u8>,
}

impl PipelineCacheDesc {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_initial_data(mut self, initial_data: Vec<u8>) -> Self {
        self.initial_data = initial_data;
        self
    }
}

/// Compute pipeline creation description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputePipelineDesc {
    pub layout: PipelineLayoutHandle,
    pub shader: ShaderModuleHandle,
    pub pipeline_cache: Option<PipelineCacheHandle>,
}

impl ComputePipelineDesc {
    pub fn new(layout: PipelineLayoutHandle, shader: ShaderModuleHandle) -> Self {
        Self {
            layout,
            shader,
            pipeline_cache: None,
        }
    }

    pub fn with_pipeline_cache(mut self, cache: PipelineCacheHandle) -> Self {
        self.pipeline_cache = Some(cache);
        self
    }
}

impl Device {
    pub fn create_shader_module(
        &self,
        desc: ShaderModuleDesc,
    ) -> Result<ShaderModuleHandle, RhiError> {
        validate_shader_module_desc(&self.caps(), &desc)?;
        let handle = {
            let mut state = self.lock_state();
            state
                .shader_modules
                .insert(ShaderModuleResource { desc: desc.clone() })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_shader_module(handle, &desc)
        {
            self.lock_state().shader_modules.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_shader_module(&self, handle: ShaderModuleHandle) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            if state.graphics_pipelines.values().any(|pipeline| {
                pipeline.desc.vertex_shader == handle
                    || pipeline.desc.fragment_shader == Some(handle)
            }) || state
                .compute_pipelines
                .values()
                .any(|pipeline| pipeline.desc.shader == handle)
            {
                return Err(RhiError::ResourceInUse(
                    "shader module is still referenced by a pipeline",
                ));
            }
            state
                .shader_modules
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("shader module"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_shader_module(handle)
        {
            self.lock_state().shader_modules.restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    pub fn shader_module_desc(
        &self,
        handle: ShaderModuleHandle,
    ) -> Result<ShaderModuleDesc, RhiError> {
        let state = self.lock_state();
        state
            .shader_modules
            .get(handle)
            .map(|module| module.desc.clone())
            .ok_or(RhiError::InvalidHandle("shader module"))
    }

    pub fn create_sampler(&self, desc: SamplerDesc) -> Result<SamplerHandle, RhiError> {
        validate_sampler_desc(&desc)?;
        if desc.max_anisotropy > 1 && !self.caps().features.sampler_anisotropy {
            return Err(RhiError::UnsupportedFeature {
                feature: "sampler anisotropy",
            });
        }
        let handle = {
            let mut state = self.lock_state();
            state
                .samplers
                .insert(SamplerResource { desc: desc.clone() })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_sampler(handle, &desc)
        {
            self.lock_state().samplers.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_sampler(&self, handle: SamplerHandle) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            if state.binding_sets.values().any(|set| {
                set.writes
                    .values()
                    .any(|resource| resource.references_sampler(handle))
            }) {
                return Err(RhiError::ResourceInUse(
                    "sampler is still referenced by a binding set",
                ));
            }
            state
                .samplers
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("sampler"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_sampler(handle)
        {
            self.lock_state().samplers.restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    pub fn sampler_desc(&self, handle: SamplerHandle) -> Result<SamplerDesc, RhiError> {
        let state = self.lock_state();
        state
            .samplers
            .get(handle)
            .map(|sampler| sampler.desc.clone())
            .ok_or(RhiError::InvalidHandle("sampler"))
    }

    pub fn create_binding_layout(
        &self,
        desc: BindingLayoutDesc,
    ) -> Result<BindingLayoutHandle, RhiError> {
        validate_binding_layout_desc(&self.caps(), &desc)?;
        let handle = {
            let mut state = self.lock_state();
            state
                .binding_layouts
                .insert(BindingLayoutResource { desc: desc.clone() })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_binding_layout(handle, &desc)
        {
            self.lock_state().binding_layouts.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_binding_layout(&self, handle: BindingLayoutHandle) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            if state
                .pipeline_layouts
                .values()
                .any(|layout| layout.desc.binding_layout == handle)
                || state.binding_sets.values().any(|set| set.layout == handle)
            {
                return Err(RhiError::ResourceInUse(
                    "binding layout is still referenced by a pipeline layout or binding set",
                ));
            }
            state
                .binding_layouts
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("binding layout"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_binding_layout(handle)
        {
            self.lock_state().binding_layouts.restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    pub fn binding_layout_desc(
        &self,
        handle: BindingLayoutHandle,
    ) -> Result<BindingLayoutDesc, RhiError> {
        let state = self.lock_state();
        state
            .binding_layouts
            .get(handle)
            .map(|layout| layout.desc.clone())
            .ok_or(RhiError::InvalidHandle("binding layout"))
    }

    pub fn create_pipeline_layout(
        &self,
        desc: PipelineLayoutDesc,
    ) -> Result<PipelineLayoutHandle, RhiError> {
        let caps = self.caps();
        let handle = {
            let mut state = self.lock_state();
            validate_pipeline_layout_desc(&caps, &state, &desc)?;
            state
                .pipeline_layouts
                .insert(PipelineLayoutResource { desc: desc.clone() })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_pipeline_layout(handle, &desc)
        {
            self.lock_state().pipeline_layouts.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_pipeline_layout(&self, handle: PipelineLayoutHandle) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            if state
                .graphics_pipelines
                .values()
                .any(|pipeline| pipeline.desc.layout == handle)
                || state
                    .compute_pipelines
                    .values()
                    .any(|pipeline| pipeline.desc.layout == handle)
            {
                return Err(RhiError::ResourceInUse(
                    "pipeline layout is still referenced by a pipeline",
                ));
            }
            state
                .pipeline_layouts
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("pipeline layout"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_pipeline_layout(handle)
        {
            self.lock_state().pipeline_layouts.restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    pub fn pipeline_layout_desc(
        &self,
        handle: PipelineLayoutHandle,
    ) -> Result<PipelineLayoutDesc, RhiError> {
        let state = self.lock_state();
        state
            .pipeline_layouts
            .get(handle)
            .map(|layout| layout.desc.clone())
            .ok_or(RhiError::InvalidHandle("pipeline layout"))
    }

    pub fn create_binding_set(
        &self,
        layout: BindingLayoutHandle,
    ) -> Result<BindingSetHandle, RhiError> {
        let handle = {
            let mut state = self.lock_state();
            if state.binding_layouts.get(layout).is_none() {
                return Err(RhiError::InvalidHandle("binding layout"));
            }
            state.binding_sets.insert(BindingSetResource {
                layout,
                writes: BTreeMap::new(),
            })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_binding_set(handle, layout)
        {
            self.lock_state().binding_sets.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_binding_set(&self, handle: BindingSetHandle) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            if state.binding_sets.get(handle).is_none() {
                return Err(RhiError::InvalidHandle("binding set"));
            }
            if self.validation_enabled()
                && binding_set_in_use(&state, handle, self.backend_device.is_some())
            {
                return Err(RhiError::ResourceInUse(
                    "binding set is referenced by a recording or executable command list",
                ));
            }
            state
                .binding_sets
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("binding set"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_binding_set(handle)
        {
            self.lock_state().binding_sets.restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    pub fn binding_set_layout(
        &self,
        handle: BindingSetHandle,
    ) -> Result<BindingLayoutHandle, RhiError> {
        let state = self.lock_state();
        state
            .binding_sets
            .get(handle)
            .map(|set| set.layout)
            .ok_or(RhiError::InvalidHandle("binding set"))
    }

    pub fn binding_set_writes(
        &self,
        handle: BindingSetHandle,
    ) -> Result<Vec<BindingSetWrite>, RhiError> {
        let state = self.lock_state();
        let set = state
            .binding_sets
            .get(handle)
            .ok_or(RhiError::InvalidHandle("binding set"))?;
        Ok(set
            .writes
            .iter()
            .map(
                |(&(group, binding, array_index), &resource)| BindingSetWrite {
                    group,
                    binding,
                    array_index,
                    resource,
                },
            )
            .collect())
    }

    pub fn update_binding_set(
        &self,
        handle: BindingSetHandle,
        writes: &[BindingSetWrite],
    ) -> Result<(), RhiError> {
        let state = self.lock_state();
        let layout = state
            .binding_sets
            .get(handle)
            .ok_or(RhiError::InvalidHandle("binding set"))?
            .layout;
        let layout_desc = state
            .binding_layouts
            .get(layout)
            .ok_or(RhiError::InvalidHandle("binding layout"))?
            .desc
            .clone();
        if self.validation_enabled()
            && binding_set_in_use(&state, handle, self.backend_device.is_some())
        {
            return Err(RhiError::ResourceInUse(
                "binding set is referenced by a recording or executable command list",
            ));
        }
        let caps = self.caps();
        let mut validated = Vec::with_capacity(writes.len());
        let mut targets = BTreeSet::new();
        for write in writes {
            let key = (write.group, write.binding, write.array_index);
            if !targets.insert(key) {
                return Err(RhiError::InvalidArgument(format!(
                    "binding set update contains duplicate write to group {} binding {} array index {}",
                    write.group, write.binding, write.array_index
                )));
            }
            validate_binding_set_write(&caps, &state, &layout_desc, write)?;
            validated.push(*write);
        }
        drop(state);
        if let Some(backend) = &self.backend_device {
            backend.update_binding_set(handle, &validated)?;
        }
        let mut state = self.lock_state();
        let set = state
            .binding_sets
            .get_mut(handle)
            .expect("validated binding set remains present");
        for write in validated {
            set.writes.insert(
                (write.group, write.binding, write.array_index),
                write.resource,
            );
        }
        Ok(())
    }

    pub fn create_pipeline_cache(
        &self,
        desc: PipelineCacheDesc,
    ) -> Result<PipelineCacheHandle, RhiError> {
        let handle = {
            let mut state = self.lock_state();
            state
                .pipeline_caches
                .insert(PipelineCacheResource { desc: desc.clone() })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_pipeline_cache(handle, &desc)
        {
            self.lock_state().pipeline_caches.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_pipeline_cache(&self, handle: PipelineCacheHandle) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            if state
                .graphics_pipelines
                .values()
                .any(|pipeline| pipeline.desc.pipeline_cache == Some(handle))
                || state
                    .compute_pipelines
                    .values()
                    .any(|pipeline| pipeline.desc.pipeline_cache == Some(handle))
            {
                return Err(RhiError::ResourceInUse(
                    "pipeline cache is still referenced by a pipeline",
                ));
            }
            state
                .pipeline_caches
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("pipeline cache"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_pipeline_cache(handle)
        {
            self.lock_state().pipeline_caches.restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    pub fn pipeline_cache_desc(
        &self,
        handle: PipelineCacheHandle,
    ) -> Result<PipelineCacheDesc, RhiError> {
        let state = self.lock_state();
        state
            .pipeline_caches
            .get(handle)
            .map(|cache| cache.desc.clone())
            .ok_or(RhiError::InvalidHandle("pipeline cache"))
    }

    pub fn pipeline_cache_data(&self, handle: PipelineCacheHandle) -> Result<Vec<u8>, RhiError> {
        let fallback = {
            let state = self.lock_state();
            state
                .pipeline_caches
                .get(handle)
                .ok_or(RhiError::InvalidHandle("pipeline cache"))?
                .desc
                .initial_data
                .clone()
        };
        if let Some(backend) = &self.backend_device
            && let Some(data) = backend.pipeline_cache_data(handle)?
        {
            return Ok(data);
        }
        Ok(fallback)
    }

    /// Merge one or more native pipeline caches into `target`. Source caches
    /// remain valid and can be reused or destroyed independently afterwards.
    pub fn merge_pipeline_caches(
        &self,
        target: PipelineCacheHandle,
        sources: &[PipelineCacheHandle],
    ) -> Result<(), RhiError> {
        {
            let state = self.lock_state();
            state
                .pipeline_caches
                .get(target)
                .ok_or(RhiError::InvalidHandle("pipeline cache"))?;
            let mut seen = BTreeSet::new();
            for &source in sources {
                if source == target {
                    return Err(RhiError::InvalidArgument(
                        "pipeline cache cannot be merged into itself".to_string(),
                    ));
                }
                if !seen.insert(source) {
                    return Err(RhiError::InvalidArgument(
                        "pipeline cache merge sources must be unique".to_string(),
                    ));
                }
                state
                    .pipeline_caches
                    .get(source)
                    .ok_or(RhiError::InvalidHandle("pipeline cache"))?;
            }
        }
        if sources.is_empty() {
            return Ok(());
        }
        if let Some(backend) = &self.backend_device {
            backend.merge_pipeline_caches(target, sources)?;
        }
        Ok(())
    }

    pub fn create_graphics_pipeline(
        &self,
        desc: GraphicsPipelineDesc,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        let caps = self.caps();
        let handle = {
            let mut state = self.lock_state();
            validate_graphics_pipeline_desc(&caps, &state, &desc)?;
            state
                .graphics_pipelines
                .insert(GraphicsPipelineResource { desc: desc.clone() })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_graphics_pipeline(handle, &desc)
        {
            self.lock_state().graphics_pipelines.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_graphics_pipeline(
        &self,
        handle: GraphicsPipelineHandle,
    ) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            state
                .graphics_pipelines
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("graphics pipeline"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_graphics_pipeline(handle)
        {
            self.lock_state()
                .graphics_pipelines
                .restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    pub fn graphics_pipeline_desc(
        &self,
        handle: GraphicsPipelineHandle,
    ) -> Result<GraphicsPipelineDesc, RhiError> {
        let state = self.lock_state();
        state
            .graphics_pipelines
            .get(handle)
            .map(|pipeline| pipeline.desc.clone())
            .ok_or(RhiError::InvalidHandle("graphics pipeline"))
    }

    pub fn create_compute_pipeline(
        &self,
        desc: ComputePipelineDesc,
    ) -> Result<ComputePipelineHandle, RhiError> {
        let handle = {
            let mut state = self.lock_state();
            validate_compute_pipeline_desc(&state, &desc)?;
            state
                .compute_pipelines
                .insert(ComputePipelineResource { desc: desc.clone() })
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.create_compute_pipeline(handle, &desc)
        {
            self.lock_state().compute_pipelines.remove(handle);
            return Err(error);
        }
        Ok(handle)
    }

    pub fn destroy_compute_pipeline(&self, handle: ComputePipelineHandle) -> Result<(), RhiError> {
        let resource = {
            let mut state = self.lock_state();
            state
                .compute_pipelines
                .remove(handle)
                .ok_or(RhiError::InvalidHandle("compute pipeline"))?
        };
        if let Some(backend) = &self.backend_device
            && let Err(error) = backend.destroy_compute_pipeline(handle)
        {
            self.lock_state()
                .compute_pipelines
                .restore(handle, resource);
            return Err(error);
        }
        Ok(())
    }

    pub fn compute_pipeline_desc(
        &self,
        handle: ComputePipelineHandle,
    ) -> Result<ComputePipelineDesc, RhiError> {
        let state = self.lock_state();
        state
            .compute_pipelines
            .get(handle)
            .map(|pipeline| pipeline.desc.clone())
            .ok_or(RhiError::InvalidHandle("compute pipeline"))
    }
}

fn validate_shader_module_desc(caps: &DeviceCaps, desc: &ShaderModuleDesc) -> Result<(), RhiError> {
    if desc.entry_point.trim().is_empty() {
        return Err(RhiError::InvalidArgument(
            "shader entry point must not be empty".to_string(),
        ));
    }
    if desc.entry_point.contains('\0') {
        return Err(RhiError::InvalidArgument(
            "shader entry point must not contain NUL".to_string(),
        ));
    }
    if desc.code.is_empty() {
        return Err(RhiError::InvalidArgument(
            "shader module code must not be empty".to_string(),
        ));
    }
    if let Some(size) = desc.workgroup_size {
        if desc.stage != ShaderStage::Compute {
            return Err(RhiError::InvalidArgument(
                "workgroup size is only valid for compute shader modules".to_string(),
            ));
        }
        for (axis, (value, limit)) in size
            .iter()
            .zip(caps.limits.max_compute_workgroup_size.iter())
            .enumerate()
        {
            if *value == 0 || *value > *limit {
                return Err(RhiError::InvalidArgument(format!(
                    "workgroup size axis {axis} value {value} must be in 1..={limit}"
                )));
            }
        }
    }
    Ok(())
}

fn validate_sampler_desc(desc: &SamplerDesc) -> Result<(), RhiError> {
    if !(1..=16).contains(&desc.max_anisotropy) {
        return Err(RhiError::InvalidArgument(format!(
            "sampler max_anisotropy {} must be in 1..=16",
            desc.max_anisotropy
        )));
    }
    if !desc.lod_min_clamp.is_finite()
        || !desc.lod_max_clamp.is_finite()
        || desc.lod_min_clamp < 0.0
        || desc.lod_min_clamp > desc.lod_max_clamp
    {
        return Err(RhiError::InvalidArgument(
            "sampler LOD clamp must be finite with 0 <= min <= max".to_string(),
        ));
    }
    Ok(())
}

fn validate_stage_flags(stages: ShaderStageFlags, label: &str) -> Result<(), RhiError> {
    if stages.is_empty() {
        return Err(RhiError::InvalidArgument(format!(
            "{label} must include at least one shader stage"
        )));
    }
    if stages.bits() & !ShaderStageFlags::ALL.bits() != 0 {
        return Err(RhiError::InvalidArgument(format!(
            "{label} contains unknown shader stage bits"
        )));
    }
    Ok(())
}

fn validate_binding_layout_desc(
    caps: &DeviceCaps,
    desc: &BindingLayoutDesc,
) -> Result<(), RhiError> {
    let mut seen = BTreeSet::new();
    for binding in &desc.bindings {
        if binding.group >= 4 || binding.group >= caps.limits.max_bind_groups {
            return Err(RhiError::InvalidArgument(format!(
                "binding group {} exceeds the four physical binding groups / device limit {}",
                binding.group, caps.limits.max_bind_groups
            )));
        }
        validate_stage_flags(binding.stages, "binding stage mask")?;
        if binding.count == 0 {
            return Err(RhiError::InvalidArgument(
                "binding count must be greater than zero".to_string(),
            ));
        }
        if binding.dynamic_offset {
            if binding.count != 1 {
                return Err(RhiError::InvalidArgument(
                    "dynamic offset bindings must have count 1".to_string(),
                ));
            }
            if !matches!(
                binding.kind,
                BindingType::UniformBuffer | BindingType::StorageBuffer
            ) {
                return Err(RhiError::InvalidArgument(
                    "dynamic offsets are only valid for uniform or storage buffers".to_string(),
                ));
            }
        }
        if binding.partially_bound {
            if !caps.features.bindless {
                return Err(RhiError::UnsupportedFeature {
                    feature: "partially bound descriptor arrays",
                });
            }
            if binding.dynamic_offset {
                return Err(RhiError::InvalidArgument(
                    "partially bound bindings cannot use dynamic offsets".to_string(),
                ));
            }
            let capacity = caps.bindless.capacity_for(binding.kind);
            if capacity == 0 {
                return Err(RhiError::UnsupportedFeature {
                    feature: "bindless descriptor arrays for this binding type",
                });
            }
            if binding.count > capacity {
                return Err(RhiError::InvalidArgument(format!(
                    "partially bound binding ({}, {}) count {} exceeds device bindless capacity {} for {:?}",
                    binding.group, binding.binding, binding.count, capacity, binding.kind
                )));
            }
        }
        if binding.kind == BindingType::InputAttachment
            && binding.stages != ShaderStageFlags::FRAGMENT
        {
            return Err(RhiError::InvalidArgument(
                "input attachment bindings must target the fragment stage only".to_string(),
            ));
        }
        if !seen.insert((binding.group, binding.binding)) {
            return Err(RhiError::InvalidArgument(format!(
                "duplicate binding {} in group {}",
                binding.binding, binding.group
            )));
        }
    }
    Ok(())
}

fn validate_pipeline_layout_desc(
    caps: &DeviceCaps,
    state: &DeviceState,
    desc: &PipelineLayoutDesc,
) -> Result<(), RhiError> {
    if state.binding_layouts.get(desc.binding_layout).is_none() {
        return Err(RhiError::InvalidHandle("binding layout"));
    }
    for (index, range) in desc.push_constant_ranges.iter().enumerate() {
        validate_stage_flags(range.stages, "push constant range stage mask")?;
        if range.size == 0 {
            return Err(RhiError::InvalidArgument(
                "push constant range size must be greater than zero".to_string(),
            ));
        }
        if !range.offset.is_multiple_of(4) || !range.size.is_multiple_of(4) {
            return Err(RhiError::InvalidArgument(
                "push constant range offset and size must be multiples of 4".to_string(),
            ));
        }
        let end = range.offset.checked_add(range.size).ok_or_else(|| {
            RhiError::InvalidArgument("push constant range overflows u32".to_string())
        })?;
        if end > caps.limits.max_push_constant_bytes {
            return Err(RhiError::InvalidArgument(format!(
                "push constant range [{}, {end}) exceeds device limit {}",
                range.offset, caps.limits.max_push_constant_bytes
            )));
        }
        for other in &desc.push_constant_ranges[index + 1..] {
            if !range.stages.intersects(other.stages) {
                continue;
            }
            let other_end = other.offset.saturating_add(other.size);
            if range.offset < other_end && other.offset < end {
                return Err(RhiError::InvalidArgument(
                    "push constant ranges overlap for an intersecting shader stage".to_string(),
                ));
            }
        }
    }
    Ok(())
}

fn binding_set_in_use(
    state: &DeviceState,
    handle: BindingSetHandle,
    include_submitted: bool,
) -> bool {
    state.command_lists.values().any(|list| {
        (matches!(
            list.state,
            CommandListState::Recording | CommandListState::Executable
        ) || (include_submitted && list.state == CommandListState::Submitted))
            && (list
            .encoder_state
            .bound_sets
            .iter()
            .flatten()
            .any(|bound| bound.set == handle)
            || list.commands.iter().any(|command| {
                matches!(command, RecordedCommand::BindBindingSet { set, .. } if *set == handle)
            }))
    })
}

fn validate_binding_set_write(
    caps: &DeviceCaps,
    state: &DeviceState,
    layout: &BindingLayoutDesc,
    write: &BindingSetWrite,
) -> Result<(), RhiError> {
    let binding = layout
        .bindings
        .iter()
        .find(|binding| binding.group == write.group && binding.binding == write.binding)
        .ok_or_else(|| {
            RhiError::InvalidArgument(format!(
                "binding ({}, {}) is not declared in the binding layout",
                write.group, write.binding
            ))
        })?;
    if write.array_index >= binding.count {
        return Err(RhiError::InvalidArgument(format!(
            "array index {} is out of range for binding ({}, {}) with count {}",
            write.array_index, write.group, write.binding, binding.count
        )));
    }
    match (binding.kind, write.resource) {
        (
            BindingType::UniformBuffer | BindingType::StorageBuffer,
            BindingResource::Buffer {
                buffer,
                offset,
                size,
            },
        ) => {
            let desc = state
                .buffers
                .get(buffer)
                .ok_or(RhiError::InvalidHandle("buffer"))?
                .desc
                .clone();
            let required = if binding.kind == BindingType::UniformBuffer {
                BufferUsage::UNIFORM
            } else {
                BufferUsage::STORAGE
            };
            if !desc.usage.contains(required) {
                return Err(RhiError::InvalidArgument(format!(
                    "buffer is missing required usage for binding type {:?}",
                    binding.kind
                )));
            }
            if size == 0 {
                return Err(RhiError::InvalidArgument(
                    "buffer binding size must be greater than zero".to_string(),
                ));
            }
            let end = offset.checked_add(size).ok_or_else(|| {
                RhiError::InvalidArgument("buffer binding range overflows u64".to_string())
            })?;
            if offset >= desc.size || end > desc.size {
                return Err(RhiError::InvalidArgument(format!(
                    "buffer binding range [{offset}, {end}) exceeds buffer size {}",
                    desc.size
                )));
            }
            let alignment = match binding.kind {
                BindingType::UniformBuffer => caps.limits.uniform_buffer_alignment,
                BindingType::StorageBuffer => caps.limits.min_storage_buffer_offset_alignment,
                _ => 0,
            };
            if alignment != 0 && !offset.is_multiple_of(u64::from(alignment)) {
                return Err(RhiError::InvalidArgument(format!(
                    "buffer binding offset {offset} is not aligned to {alignment} for {:?}",
                    binding.kind
                )));
            }
        }
        (BindingType::SampledTexture, BindingResource::TextureView(view)) => {
            let (view_desc, _, texture) = binding_view_info(state, view)?;
            if !texture.usage.contains(TextureUsage::SAMPLED) {
                return Err(RhiError::InvalidArgument(
                    "texture view texture is missing SAMPLED usage".to_string(),
                ));
            }
            if view_desc.aspect == TextureAspect::Stencil {
                return Err(RhiError::InvalidArgument(
                    "stencil-only texture views cannot be sampled".to_string(),
                ));
            }
        }
        (BindingType::InputAttachment, BindingResource::TextureView(view)) => {
            let (view_desc, format, texture) = binding_view_info(state, view)?;
            if !texture.usage.contains(TextureUsage::INPUT_ATTACHMENT) {
                return Err(RhiError::InvalidArgument(
                    "input attachment texture is missing INPUT_ATTACHMENT usage".to_string(),
                ));
            }
            if format.is_depth_stencil() {
                if matches!(
                    view_desc.aspect,
                    TextureAspect::Color | TextureAspect::Stencil
                ) {
                    return Err(RhiError::InvalidArgument(
                        "input attachment depth views must select the depth or combined aspect"
                            .to_string(),
                    ));
                }
            } else if view_desc.aspect != TextureAspect::Color {
                return Err(RhiError::InvalidArgument(
                    "input attachment views must select the color aspect with a color format"
                        .to_string(),
                ));
            }
            if view_desc.mip_level_count != 1 {
                return Err(RhiError::InvalidArgument(
                    "input attachment views must cover exactly one mip level".to_string(),
                ));
            }
            if !matches!(
                view_desc.view_type,
                TextureViewType::D2 | TextureViewType::D2Array
            ) {
                return Err(RhiError::InvalidArgument(
                    "input attachment views must be D2 or D2Array".to_string(),
                ));
            }
        }
        (BindingType::StorageTexture, BindingResource::TextureView(view)) => {
            let (view_desc, format, texture) = binding_view_info(state, view)?;
            if !texture.usage.contains(TextureUsage::STORAGE) {
                return Err(RhiError::InvalidArgument(
                    "texture view texture is missing STORAGE usage".to_string(),
                ));
            }
            if view_desc.aspect != TextureAspect::Color || format.is_depth_stencil() {
                return Err(RhiError::InvalidArgument(
                    "storage texture views must select a color aspect with a color format"
                        .to_string(),
                ));
            }
        }
        (BindingType::Sampler, BindingResource::Sampler(sampler)) => {
            if state.samplers.get(sampler).is_none() {
                return Err(RhiError::InvalidHandle("sampler"));
            }
        }
        (
            BindingType::CombinedImageSampler,
            BindingResource::CombinedImageSampler { view, sampler },
        ) => {
            let (view_desc, _, texture) = binding_view_info(state, view)?;
            if !texture.usage.contains(TextureUsage::SAMPLED) {
                return Err(RhiError::InvalidArgument(
                    "combined image texture is missing SAMPLED usage".to_string(),
                ));
            }
            if view_desc.aspect == TextureAspect::Stencil {
                return Err(RhiError::InvalidArgument(
                    "stencil-only texture views cannot be sampled".to_string(),
                ));
            }
            if state.samplers.get(sampler).is_none() {
                return Err(RhiError::InvalidHandle("sampler"));
            }
        }
        _ => {
            return Err(RhiError::InvalidArgument(format!(
                "binding resource does not match declared binding type {:?}",
                binding.kind
            )));
        }
    }
    Ok(())
}

fn binding_view_info(
    state: &DeviceState,
    handle: TextureViewHandle,
) -> Result<(crate::TextureViewDesc, TextureFormat, crate::TextureDesc), RhiError> {
    let view = state
        .texture_views
        .get(handle)
        .ok_or(RhiError::InvalidHandle("texture view"))?;
    let texture = state
        .textures
        .get(view.desc.texture)
        .ok_or(RhiError::InvalidHandle("texture"))?;
    Ok((view.desc.clone(), view.format, texture.desc.clone()))
}

fn validate_graphics_pipeline_desc(
    caps: &DeviceCaps,
    state: &DeviceState,
    desc: &GraphicsPipelineDesc,
) -> Result<(), RhiError> {
    if state.pipeline_layouts.get(desc.layout).is_none() {
        return Err(RhiError::InvalidHandle("pipeline layout"));
    }
    let vertex = state
        .shader_modules
        .get(desc.vertex_shader)
        .ok_or(RhiError::InvalidHandle("vertex shader"))?;
    if vertex.desc.stage != ShaderStage::Vertex {
        return Err(RhiError::InvalidArgument(
            "vertex pipeline shader must have the Vertex stage".to_string(),
        ));
    }
    if let Some(fragment_handle) = desc.fragment_shader {
        let fragment = state
            .shader_modules
            .get(fragment_handle)
            .ok_or(RhiError::InvalidHandle("fragment shader"))?;
        if fragment.desc.stage != ShaderStage::Fragment {
            return Err(RhiError::InvalidArgument(
                "fragment pipeline shader must have the Fragment stage".to_string(),
            ));
        }
    }
    let render_pass = state
        .render_passes
        .get(desc.render_pass)
        .ok_or(RhiError::InvalidHandle("render pass"))?
        .desc
        .clone();
    if desc.subpass >= render_pass.subpass_count {
        return Err(RhiError::InvalidArgument(format!(
            "graphics pipeline subpass {} exceeds render pass subpass count {}",
            desc.subpass, render_pass.subpass_count
        )));
    }
    if desc.color_targets.len() != render_pass.color_attachments.len() {
        return Err(RhiError::InvalidArgument(format!(
            "graphics pipeline declares {} color targets but render pass has {} color attachments",
            desc.color_targets.len(),
            render_pass.color_attachments.len()
        )));
    }
    if !desc.color_targets.is_empty() && desc.fragment_shader.is_none() {
        return Err(RhiError::InvalidArgument(
            "graphics pipeline with color targets requires a fragment shader".to_string(),
        ));
    }
    for (index, (target, attachment)) in desc
        .color_targets
        .iter()
        .zip(render_pass.color_attachments.iter())
        .enumerate()
    {
        if target.format != attachment.format {
            return Err(RhiError::InvalidArgument(format!(
                "color target {index} format {:?} does not match render pass attachment format {:?}",
                target.format, attachment.format
            )));
        }
    }
    validate_render_pass_multisample(&render_pass, desc.multisample.sample_count)?;
    if desc.depth_stencil.is_some() && render_pass.depth_stencil.is_none() {
        return Err(RhiError::InvalidArgument(
            "graphics pipeline declares depth/stencil state but the render pass has no depth/stencil attachment"
                .to_string(),
        ));
    }
    if desc.depth_stencil.is_none() && render_pass.depth_stencil.is_some() {
        return Err(RhiError::InvalidArgument(
            "graphics pipeline must declare depth/stencil state for a render pass with a depth/stencil attachment"
                .to_string(),
        ));
    }
    if desc.vertex_buffers.len() > caps.limits.max_vertex_buffers as usize {
        return Err(RhiError::InvalidArgument(format!(
            "graphics pipeline declares {} vertex buffers; device limit is {}",
            desc.vertex_buffers.len(),
            caps.limits.max_vertex_buffers
        )));
    }
    let mut locations = BTreeSet::new();
    for (slot, layout) in desc.vertex_buffers.iter().enumerate() {
        if layout.stride == 0 {
            return Err(RhiError::InvalidArgument(format!(
                "vertex buffer slot {slot} stride must be greater than zero"
            )));
        }
        for attribute in &layout.attributes {
            let end = attribute
                .offset
                .checked_add(attribute.format.byte_size())
                .ok_or_else(|| {
                    RhiError::InvalidArgument(format!(
                        "vertex attribute location {} offset overflows u32",
                        attribute.location
                    ))
                })?;
            if end > layout.stride {
                return Err(RhiError::InvalidArgument(format!(
                    "vertex attribute location {} range [{}, {end}) exceeds slot {slot} stride {}",
                    attribute.location, attribute.offset, layout.stride
                )));
            }
            if !locations.insert(attribute.location) {
                return Err(RhiError::InvalidArgument(format!(
                    "duplicate vertex attribute location {}",
                    attribute.location
                )));
            }
        }
    }
    let mut dynamic_states = BTreeSet::new();
    for state in &desc.dynamic_states {
        if !dynamic_states.insert(*state) {
            return Err(RhiError::InvalidArgument(format!(
                "duplicate dynamic state {state:?}"
            )));
        }
    }
    match desc.viewport {
        Some(viewport) => validate_viewport(viewport)?,
        None if !dynamic_states.contains(&DynamicState::Viewport) => {
            return Err(RhiError::InvalidArgument(
                "graphics pipeline must declare a static viewport or enable DynamicState::Viewport"
                    .to_string(),
            ));
        }
        None => {}
    }
    match desc.scissor {
        Some(scissor) => validate_scissor(scissor)?,
        None if !dynamic_states.contains(&DynamicState::Scissor) => {
            return Err(RhiError::InvalidArgument(
                "graphics pipeline must declare a static scissor rectangle or enable DynamicState::Scissor"
                    .to_string(),
            ));
        }
        None => {}
    }
    if let Some(cache) = desc.pipeline_cache
        && state.pipeline_caches.get(cache).is_none()
    {
        return Err(RhiError::InvalidHandle("pipeline cache"));
    }
    Ok(())
}

pub(crate) fn validate_viewport(viewport: Viewport) -> Result<(), RhiError> {
    if !viewport.x.is_finite()
        || !viewport.y.is_finite()
        || !viewport.width.is_finite()
        || !viewport.height.is_finite()
        || !viewport.min_depth.is_finite()
        || !viewport.max_depth.is_finite()
        || viewport.width <= 0.0
        || viewport.height <= 0.0
        || viewport.min_depth < 0.0
        || viewport.max_depth > 1.0
        || viewport.min_depth > viewport.max_depth
    {
        return Err(RhiError::InvalidArgument(
            "viewport must be finite with positive size and 0 <= min_depth <= max_depth <= 1"
                .to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_scissor(scissor: Rect2D) -> Result<(), RhiError> {
    if scissor.x < 0 || scissor.y < 0 || scissor.width == 0 || scissor.height == 0 {
        return Err(RhiError::InvalidArgument(
            "scissor rectangle must have a non-negative origin and positive extent".to_string(),
        ));
    }
    Ok(())
}

fn validate_render_pass_multisample(
    render_pass: &RenderPassDesc,
    sample_count: u8,
) -> Result<(), RhiError> {
    if !matches!(sample_count, 1 | 2 | 4 | 8) {
        return Err(RhiError::InvalidArgument(format!(
            "unsupported pipeline sample count {sample_count}"
        )));
    }
    let expected = render_pass
        .color_attachments
        .first()
        .map(|attachment| attachment.sample_count)
        .or_else(|| {
            render_pass
                .depth_stencil
                .as_ref()
                .map(|attachment| attachment.sample_count)
        })
        .or_else(|| {
            render_pass
                .input_attachments
                .first()
                .map(|attachment| attachment.sample_count)
        })
        .ok_or_else(|| RhiError::InvalidArgument("render pass has no attachments".to_string()))?;
    if sample_count != expected {
        return Err(RhiError::InvalidArgument(format!(
            "pipeline sample count {sample_count} does not match render pass sample count {expected}"
        )));
    }
    Ok(())
}

fn validate_compute_pipeline_desc(
    state: &DeviceState,
    desc: &ComputePipelineDesc,
) -> Result<(), RhiError> {
    if state.pipeline_layouts.get(desc.layout).is_none() {
        return Err(RhiError::InvalidHandle("pipeline layout"));
    }
    let shader = state
        .shader_modules
        .get(desc.shader)
        .ok_or(RhiError::InvalidHandle("compute shader"))?;
    if shader.desc.stage != ShaderStage::Compute {
        return Err(RhiError::InvalidArgument(
            "compute pipeline shader must have the Compute stage".to_string(),
        ));
    }
    if let Some(cache) = desc.pipeline_cache
        && state.pipeline_caches.get(cache).is_none()
    {
        return Err(RhiError::InvalidHandle("pipeline cache"));
    }
    Ok(())
}
