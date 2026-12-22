//! RenderGraph GPU resource table and semantic-to-RHI state translation.

use std::collections::{BTreeMap, BTreeSet};

use crate::graph::{
    ExecutionPlan, RenderGraph, ResolutionPlan, ResourceAccess, ResourceDesc, ResourceFlags,
    ResourceId, ResourceKind, ResourceLifetime, ResourceSize, ResourceState,
};
use resonate_rhi::{
    AccessFlags, BufferDesc, BufferHandle, BufferState, BufferUsage, Device, MemoryKind,
    PipelineStage, RhiError, TextureDesc, TextureDimension, TextureFormat, TextureHandle,
    TextureLayout, TextureState, TextureUsage,
};
use thiserror::Error;

/// Physical GPU resource created or bound for a RenderGraph resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GpuResource {
    Buffer(BufferHandle),
    Texture(TextureHandle),
}

impl GpuResource {
    pub fn is_texture(self) -> bool {
        matches!(self, Self::Texture(_))
    }

    pub fn is_buffer(self) -> bool {
        matches!(self, Self::Buffer(_))
    }

    pub fn as_texture(self) -> Option<TextureHandle> {
        match self {
            Self::Texture(handle) => Some(handle),
            Self::Buffer(_) => None,
        }
    }

    pub fn as_buffer(self) -> Option<BufferHandle> {
        match self {
            Self::Buffer(handle) => Some(handle),
            Self::Texture(_) => None,
        }
    }

    fn kind_name(self) -> &'static str {
        match self {
            Self::Buffer(_) => "buffer",
            Self::Texture(_) => "texture",
        }
    }
}

/// Errors from GPU resource creation, external binding validation, and state translation.
#[derive(Debug, Error)]
pub enum RenderError {
    #[error("RHI error: {0}")]
    Rhi(#[from] RhiError),
    #[error("frame data error: {0}")]
    FrameData(#[from] crate::graph::FrameDataError),
    #[error("resource {resource:?} '{name}' requires a resolved size, got {size:?}")]
    UnresolvedResourceSize {
        resource: ResourceId,
        name: String,
        size: ResourceSize,
    },
    #[error("buffer resource {resource:?} '{name}' requires a positive byte size, got {size}")]
    InvalidBufferSize {
        resource: ResourceId,
        name: String,
        size: u64,
    },
    #[error("texture resource {resource:?} '{name}' requires a resolved sample count")]
    UnresolvedResourceSampleCount { resource: ResourceId, name: String },
    #[error("texture resource {resource:?} '{name}' must declare at least one format")]
    MissingTextureFormat { resource: ResourceId, name: String },
    #[error("resource kind {kind:?} is not supported for resource {resource:?} '{name}'")]
    UnsupportedResourceKind {
        resource: ResourceId,
        name: String,
        kind: ResourceKind,
    },
    #[error("external resource {resource:?} '{name}' requires a caller GPU binding")]
    MissingExternalBinding { resource: ResourceId, name: String },
    #[error(
        "external binding for resource {resource:?} '{name}' has kind {actual}, expected {expected:?}"
    )]
    ExternalKindMismatch {
        resource: ResourceId,
        name: String,
        expected: ResourceKind,
        actual: &'static str,
    },
    #[error("external binding for resource {resource:?} '{name}' violates its contract: {message}")]
    ExternalContractMismatch {
        resource: ResourceId,
        name: String,
        message: String,
    },
    #[error("external binding supplied for non-external resource {resource:?} '{name}'")]
    UnexpectedExternalBinding { resource: ResourceId, name: String },
    #[error("external binding supplied for resource {0:?}, which is not in the plan")]
    UnknownExternalBinding(ResourceId),
}

/// Owns GPU resources created for one RenderGraph plan and tracks external bindings.
#[derive(Debug)]
pub struct RenderResources {
    resources: BTreeMap<ResourceId, GpuResource>,
    owned: Vec<(ResourceId, GpuResource)>,
    external: BTreeSet<ResourceId>,
    destroyed: bool,
}

impl RenderResources {
    /// Materialize every plan resource on `device`. External resources must be
    /// supplied in `external`; all other resources are created and owned.
    pub fn create(
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        resolution: &ResolutionPlan,
        device: &Device,
        external: &BTreeMap<ResourceId, GpuResource>,
    ) -> Result<Self, RenderError> {
        let plan_resources: BTreeSet<ResourceId> = plan.resources().iter().copied().collect();
        for &resource in external.keys() {
            let desc = graph
                .resource(resource)
                .ok_or(RenderError::UnknownExternalBinding(resource))?;
            if !plan_resources.contains(&resource) {
                return Err(RenderError::UnknownExternalBinding(resource));
            }
            if desc.lifetime != ResourceLifetime::External {
                return Err(RenderError::UnexpectedExternalBinding {
                    resource,
                    name: desc.name.clone(),
                });
            }
        }

        let memoryless_candidates: BTreeSet<ResourceId> = plan
            .render_pass_group_lowerings()
            .iter()
            .flat_map(|lowering| lowering.attachments.iter())
            .filter(|attachment| attachment.memoryless_candidate)
            .map(|attachment| attachment.resource)
            .collect();
        let mut resources = BTreeMap::new();
        let mut owned: Vec<(ResourceId, GpuResource)> = Vec::new();
        let mut external_ids = BTreeSet::new();
        for &resource in plan.resources() {
            let Some(desc) = graph.resource(resource) else {
                continue;
            };
            if desc.lifetime == ResourceLifetime::External {
                let binding = *external.get(&resource).ok_or_else(|| {
                    RenderError::MissingExternalBinding {
                        resource,
                        name: desc.name.clone(),
                    }
                })?;
                validate_external_binding(
                    device,
                    resource,
                    desc,
                    resolution.resource_size(resource),
                    resolution.resource_sample_count(resource),
                    resolution.resource_format(resource),
                    binding,
                )?;
                external_ids.insert(resource);
                resources.insert(resource, binding);
                continue;
            }
            let created = match create_owned_resource(
                device,
                plan,
                resource,
                desc,
                ResolvedResource {
                    size: resolution.resource_size(resource),
                    samples: resolution.resource_sample_count(resource),
                    format: resolution.resource_format(resource),
                    memoryless_candidate: memoryless_candidates.contains(&resource),
                },
            ) {
                Ok(created) => created,
                Err(error) => {
                    destroy_owned(device, &owned);
                    return Err(error);
                }
            };
            owned.push((resource, created));
            resources.insert(resource, created);
        }
        Ok(Self {
            resources,
            owned,
            external: external_ids,
            destroyed: false,
        })
    }

    /// Validate and replace external bindings without recreating owned
    /// resources. The update is transactional: every binding is validated
    /// before any map entry changes.
    pub fn update_external_bindings(
        &mut self,
        device: &Device,
        graph: &RenderGraph,
        plan: &ExecutionPlan,
        resolution: &ResolutionPlan,
        external: &BTreeMap<ResourceId, GpuResource>,
    ) -> Result<(), RenderError> {
        let plan_resources: BTreeSet<ResourceId> = plan.resources().iter().copied().collect();
        for &resource in external.keys() {
            let desc = graph
                .resource(resource)
                .ok_or(RenderError::UnknownExternalBinding(resource))?;
            if !plan_resources.contains(&resource) {
                return Err(RenderError::UnknownExternalBinding(resource));
            }
            if desc.lifetime != ResourceLifetime::External {
                return Err(RenderError::UnexpectedExternalBinding {
                    resource,
                    name: desc.name.clone(),
                });
            }
        }
        let mut validated = Vec::new();
        let mut external_ids = BTreeSet::new();
        for &resource in plan.resources() {
            let Some(desc) = graph.resource(resource) else {
                continue;
            };
            if desc.lifetime != ResourceLifetime::External {
                continue;
            }
            let binding = external.get(&resource).copied().ok_or_else(|| {
                RenderError::MissingExternalBinding {
                    resource,
                    name: desc.name.clone(),
                }
            })?;
            validate_external_binding(
                device,
                resource,
                desc,
                resolution.resource_size(resource),
                resolution.resource_sample_count(resource),
                resolution.resource_format(resource),
                binding,
            )?;
            if self.owned.iter().any(|(owned, _)| *owned == resource) {
                return Err(RenderError::UnexpectedExternalBinding {
                    resource,
                    name: desc.name.clone(),
                });
            }
            external_ids.insert(resource);
            validated.push((resource, binding));
        }
        for (resource, binding) in validated {
            self.resources.insert(resource, binding);
        }
        self.external = external_ids;
        Ok(())
    }

    pub fn get(&self, resource: ResourceId) -> Option<GpuResource> {
        self.resources.get(&resource).copied()
    }

    pub fn resources(&self) -> &BTreeMap<ResourceId, GpuResource> {
        &self.resources
    }

    pub fn is_external(&self, resource: ResourceId) -> bool {
        self.external.contains(&resource)
    }

    pub fn owned_count(&self) -> usize {
        self.owned.len()
    }

    pub fn external_count(&self) -> usize {
        self.external.len()
    }

    pub fn is_destroyed(&self) -> bool {
        self.destroyed
    }

    /// Destroy owned resources. External bindings remain owned by the caller.
    pub fn destroy(&mut self, device: &Device) -> Result<(), RhiError> {
        if self.destroyed {
            return Ok(());
        }
        for &(_, resource) in &self.owned {
            match resource {
                GpuResource::Buffer(handle) => device.destroy_buffer(handle)?,
                GpuResource::Texture(handle) => device.destroy_texture(handle)?,
            }
        }
        for (resource, _) in self.owned.drain(..) {
            self.resources.remove(&resource);
        }
        self.destroyed = true;
        Ok(())
    }
}

fn destroy_owned(device: &Device, owned: &[(ResourceId, GpuResource)]) {
    for &(_, resource) in owned.iter().rev() {
        let _ = match resource {
            GpuResource::Buffer(handle) => device.destroy_buffer(handle),
            GpuResource::Texture(handle) => device.destroy_texture(handle),
        };
    }
}

fn validate_external_binding(
    device: &Device,
    resource: ResourceId,
    desc: &ResourceDesc,
    resolved: Option<ResourceSize>,
    selected_samples: Option<u8>,
    selected_format: Option<TextureFormat>,
    binding: GpuResource,
) -> Result<(), RenderError> {
    if desc.kind.is_texture() {
        let handle = binding
            .as_texture()
            .ok_or_else(|| RenderError::ExternalKindMismatch {
                resource,
                name: desc.name.clone(),
                expected: desc.kind,
                actual: binding.kind_name(),
            })?;
        let texture = device.texture_desc(handle)?;
        if let Some(selected) = selected_format
            && texture.format != selected
        {
            return Err(RenderError::ExternalContractMismatch {
                resource,
                name: desc.name.clone(),
                message: format!(
                    "texture format {:?} does not match resolved format {selected:?} (declared candidates {:?})",
                    texture.format, desc.formats
                ),
            });
        }
        if !desc.sample_counts.is_empty() && !desc.sample_counts.contains(&texture.sample_count) {
            return Err(RenderError::ExternalContractMismatch {
                resource,
                name: desc.name.clone(),
                message: format!(
                    "sample count {} is not one of {:?}",
                    texture.sample_count, desc.sample_counts
                ),
            });
        }
        if let Some(selected) = selected_samples
            && texture.sample_count != selected
        {
            return Err(RenderError::ExternalContractMismatch {
                resource,
                name: desc.name.clone(),
                message: format!(
                    "sample count {} does not match resolved sample count {selected}",
                    texture.sample_count
                ),
            });
        }
        if let Some(ResourceSize::TextureExtent(extent)) = resolved {
            if texture.width != extent.width || texture.height != extent.height {
                return Err(RenderError::ExternalContractMismatch {
                    resource,
                    name: desc.name.clone(),
                    message: format!(
                        "texture extent {}x{} does not match resolved {}x{}",
                        texture.width, texture.height, extent.width, extent.height
                    ),
                });
            }
            if matches!(desc.kind, ResourceKind::Texture3D)
                && texture.depth_or_layers != extent.depth
            {
                return Err(RenderError::ExternalContractMismatch {
                    resource,
                    name: desc.name.clone(),
                    message: format!(
                        "3D texture depth {} does not match resolved {}",
                        texture.depth_or_layers, extent.depth
                    ),
                });
            }
            if matches!(desc.kind, ResourceKind::Texture2DArray)
                && texture.depth_or_layers != extent.depth
            {
                return Err(RenderError::ExternalContractMismatch {
                    resource,
                    name: desc.name.clone(),
                    message: format!(
                        "texture array layers {} do not match resolved {}",
                        texture.depth_or_layers, extent.depth
                    ),
                });
            }
        }
        return Ok(());
    }
    let handle = binding
        .as_buffer()
        .ok_or_else(|| RenderError::ExternalKindMismatch {
            resource,
            name: desc.name.clone(),
            expected: desc.kind,
            actual: binding.kind_name(),
        })?;
    let buffer = device.buffer_desc(handle)?;
    if let Some(ResourceSize::BufferBytes(bytes)) = resolved
        && buffer.size < bytes
    {
        return Err(RenderError::ExternalContractMismatch {
            resource,
            name: desc.name.clone(),
            message: format!(
                "buffer size {} is smaller than resolved contract {bytes}",
                buffer.size
            ),
        });
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct ResolvedResource {
    size: Option<ResourceSize>,
    samples: Option<u8>,
    format: Option<TextureFormat>,
    memoryless_candidate: bool,
}

fn create_owned_resource(
    device: &Device,
    plan: &ExecutionPlan,
    resource: ResourceId,
    desc: &ResourceDesc,
    resolved: ResolvedResource,
) -> Result<GpuResource, RenderError> {
    if desc.kind.is_texture() {
        return create_texture(device, plan, resource, desc, resolved).map(GpuResource::Texture);
    }
    if desc.kind.is_buffer() {
        return create_buffer(device, plan, resource, desc, resolved.size).map(GpuResource::Buffer);
    }
    Err(RenderError::UnsupportedResourceKind {
        resource,
        name: desc.name.clone(),
        kind: desc.kind,
    })
}

fn create_buffer(
    device: &Device,
    plan: &ExecutionPlan,
    resource: ResourceId,
    desc: &ResourceDesc,
    resolved: Option<ResourceSize>,
) -> Result<BufferHandle, RenderError> {
    let size = match resolved {
        Some(ResourceSize::BufferBytes(bytes)) => bytes,
        other => {
            return Err(RenderError::UnresolvedResourceSize {
                resource,
                name: desc.name.clone(),
                size: other.unwrap_or(ResourceSize::Unspecified),
            });
        }
    };
    if size == 0 {
        return Err(RenderError::InvalidBufferSize {
            resource,
            name: desc.name.clone(),
            size,
        });
    }
    let mut usage = BufferUsage::NONE;
    match desc.kind {
        ResourceKind::UniformBuffer => usage = usage | BufferUsage::UNIFORM,
        ResourceKind::IndirectArgs | ResourceKind::IndirectCount => {
            usage = usage | BufferUsage::INDIRECT;
        }
        _ => {}
    }
    let mut host_readback = desc.flags.contains(ResourceFlags::READBACK);
    for access in plan
        .accesses()
        .iter()
        .filter(|access| access.resource == resource)
    {
        match access.access {
            ResourceAccess::UniformRead => usage = usage | BufferUsage::UNIFORM,
            ResourceAccess::StorageRead
            | ResourceAccess::StorageWrite
            | ResourceAccess::StorageReadWrite => usage = usage | BufferUsage::STORAGE,
            ResourceAccess::VertexRead => usage = usage | BufferUsage::VERTEX,
            ResourceAccess::IndexRead => usage = usage | BufferUsage::INDEX,
            ResourceAccess::IndirectRead => usage = usage | BufferUsage::INDIRECT,
            ResourceAccess::CopySource => usage = usage | BufferUsage::COPY_SRC,
            ResourceAccess::CopyTarget | ResourceAccess::Clear => {
                usage = usage | BufferUsage::COPY_DST;
            }
            ResourceAccess::HostReadback => {
                host_readback = true;
                usage = usage | BufferUsage::COPY_SRC;
            }
            _ => {}
        }
    }
    if usage.is_empty() {
        usage = BufferUsage::STORAGE;
    }
    let memory = if host_readback {
        MemoryKind::Readback
    } else {
        MemoryKind::DeviceLocal
    };
    Ok(device.create_buffer(BufferDesc {
        size,
        usage,
        memory,
        initial_state: buffer_state_for(desc.initial_state),
    })?)
}

fn create_texture(
    device: &Device,
    plan: &ExecutionPlan,
    resource: ResourceId,
    desc: &ResourceDesc,
    resolved: ResolvedResource,
) -> Result<TextureHandle, RenderError> {
    let memoryless = resolved.memoryless_candidate && device.caps().features.memoryless_attachments;
    let extent = match resolved.size {
        Some(ResourceSize::TextureExtent(extent)) => extent,
        other => {
            return Err(RenderError::UnresolvedResourceSize {
                resource,
                name: desc.name.clone(),
                size: other.unwrap_or(ResourceSize::Unspecified),
            });
        }
    };
    let sample_count =
        resolved
            .samples
            .ok_or_else(|| RenderError::UnresolvedResourceSampleCount {
                resource,
                name: desc.name.clone(),
            })?;
    let format = resolved
        .format
        .ok_or_else(|| RenderError::MissingTextureFormat {
            resource,
            name: desc.name.clone(),
        })?;
    let (dimension, depth_or_layers) = match desc.kind {
        ResourceKind::Texture2D => (TextureDimension::D2, 1),
        ResourceKind::Texture2DArray => (TextureDimension::D2, extent.depth.max(1)),
        ResourceKind::TextureCube => (TextureDimension::D2, 6),
        ResourceKind::Texture3D => (TextureDimension::D3, extent.depth.max(1)),
        _ => {
            return Err(RenderError::UnsupportedResourceKind {
                resource,
                name: desc.name.clone(),
                kind: desc.kind,
            });
        }
    };
    let mut usage = TextureUsage::NONE;
    let mut host_readback = desc.flags.contains(ResourceFlags::READBACK);
    for access in plan
        .accesses()
        .iter()
        .filter(|access| access.resource == resource)
    {
        match access.access {
            ResourceAccess::SampledRead => {
                usage = usage | TextureUsage::SAMPLED;
            }
            ResourceAccess::DepthStencilRead => {
                usage = usage | TextureUsage::SAMPLED | TextureUsage::DEPTH_STENCIL_ATTACHMENT;
            }
            ResourceAccess::InputAttachmentRead => {
                usage = usage | TextureUsage::INPUT_ATTACHMENT;
                if !format.is_depth_stencil() {
                    usage = usage | TextureUsage::SAMPLED;
                }
            }
            ResourceAccess::StorageRead
            | ResourceAccess::StorageWrite
            | ResourceAccess::StorageReadWrite => usage = usage | TextureUsage::STORAGE,
            ResourceAccess::ColorAttachmentWrite { .. } => {
                usage = usage | TextureUsage::COLOR_ATTACHMENT;
            }
            ResourceAccess::DepthStencilAttachmentWrite { .. } => {
                usage = usage | TextureUsage::DEPTH_STENCIL_ATTACHMENT;
            }
            ResourceAccess::ResolveSource => {
                usage = usage
                    | if format.is_depth_stencil() {
                        TextureUsage::DEPTH_STENCIL_ATTACHMENT
                    } else {
                        TextureUsage::COLOR_ATTACHMENT
                    }
                    | TextureUsage::COPY_SRC;
            }
            ResourceAccess::ResolveTarget => {
                usage = usage
                    | if format.is_depth_stencil() {
                        TextureUsage::DEPTH_STENCIL_ATTACHMENT
                    } else {
                        TextureUsage::COLOR_ATTACHMENT
                    }
                    | TextureUsage::COPY_DST;
            }
            ResourceAccess::CopySource => usage = usage | TextureUsage::COPY_SRC,
            ResourceAccess::CopyTarget | ResourceAccess::Clear => {
                usage = usage | TextureUsage::COPY_DST;
            }
            ResourceAccess::HostReadback => {
                host_readback = true;
                usage = usage | TextureUsage::COPY_SRC;
            }
            ResourceAccess::Present => usage = usage | TextureUsage::PRESENT,
            _ => {}
        }
    }
    if host_readback {
        usage = usage | TextureUsage::COPY_SRC;
    }
    if usage.is_empty() {
        usage = TextureUsage::SAMPLED;
    }
    if memoryless {
        let mut transient_usage = TextureUsage::TRANSIENT_ATTACHMENT;
        for required in [
            TextureUsage::COLOR_ATTACHMENT,
            TextureUsage::DEPTH_STENCIL_ATTACHMENT,
            TextureUsage::INPUT_ATTACHMENT,
        ] {
            if usage.contains(required) {
                transient_usage = transient_usage | required;
            }
        }
        usage = transient_usage;
    }
    let memory = if memoryless {
        MemoryKind::Lazy
    } else if host_readback {
        MemoryKind::Readback
    } else {
        MemoryKind::DeviceLocal
    };
    Ok(device.create_texture(TextureDesc {
        dimension,
        width: extent.width,
        height: extent.height,
        depth_or_layers,
        mip_levels: 1,
        sample_count,
        format,
        usage,
        memory,
        initial_state: texture_state_for_format(desc.initial_state, format),
    })?)
}

fn rhi_state_parts(state: ResourceState) -> (PipelineStage, AccessFlags, TextureLayout) {
    match state {
        ResourceState::Undefined => (
            PipelineStage::NONE,
            AccessFlags::NONE,
            TextureLayout::Undefined,
        ),
        ResourceState::SampledRead => (
            PipelineStage::VERTEX_SHADER
                | PipelineStage::FRAGMENT_SHADER
                | PipelineStage::COMPUTE_SHADER,
            AccessFlags::SHADER_SAMPLED_READ,
            TextureLayout::ShaderReadOnlyOptimal,
        ),
        ResourceState::UniformRead => (
            PipelineStage::ALL_COMMANDS,
            AccessFlags::UNIFORM_READ,
            TextureLayout::ShaderReadOnlyOptimal,
        ),
        ResourceState::StorageRead => (
            PipelineStage::COMPUTE_SHADER,
            AccessFlags::SHADER_STORAGE_READ,
            TextureLayout::General,
        ),
        ResourceState::StorageWrite => (
            PipelineStage::COMPUTE_SHADER,
            AccessFlags::SHADER_STORAGE_WRITE,
            TextureLayout::General,
        ),
        ResourceState::StorageReadWrite => (
            PipelineStage::COMPUTE_SHADER,
            AccessFlags::SHADER_STORAGE_READ | AccessFlags::SHADER_STORAGE_WRITE,
            TextureLayout::General,
        ),
        ResourceState::ColorAttachment => (
            PipelineStage::RENDER_TARGET,
            AccessFlags::COLOR_ATTACHMENT_WRITE,
            TextureLayout::ColorAttachmentOptimal,
        ),
        ResourceState::DepthStencilRead => (
            PipelineStage::DEPTH_STENCIL,
            AccessFlags::DEPTH_STENCIL_READ,
            TextureLayout::DepthStencilAttachmentOptimal,
        ),
        ResourceState::DepthStencilAttachment => (
            PipelineStage::DEPTH_STENCIL,
            AccessFlags::DEPTH_STENCIL_READ | AccessFlags::DEPTH_STENCIL_WRITE,
            TextureLayout::DepthStencilAttachmentOptimal,
        ),
        ResourceState::InputAttachment => (
            PipelineStage::FRAGMENT_SHADER,
            AccessFlags::SHADER_SAMPLED_READ,
            TextureLayout::ShaderReadOnlyOptimal,
        ),
        ResourceState::ResolveSource => (
            PipelineStage::RENDER_TARGET,
            AccessFlags::COLOR_ATTACHMENT_READ,
            TextureLayout::ColorAttachmentOptimal,
        ),
        ResourceState::ResolveTarget => (
            PipelineStage::RENDER_TARGET,
            AccessFlags::COLOR_ATTACHMENT_WRITE,
            TextureLayout::ColorAttachmentOptimal,
        ),
        ResourceState::CopySource => (
            PipelineStage::TRANSFER,
            AccessFlags::TRANSFER_READ,
            TextureLayout::TransferSrcOptimal,
        ),
        ResourceState::CopyTarget | ResourceState::Clear => (
            PipelineStage::TRANSFER,
            AccessFlags::TRANSFER_WRITE,
            TextureLayout::TransferDstOptimal,
        ),
        ResourceState::VertexInput => (
            PipelineStage::VERTEX_INPUT,
            AccessFlags::VERTEX_BUFFER_READ,
            TextureLayout::ShaderReadOnlyOptimal,
        ),
        ResourceState::IndexInput => (
            PipelineStage::VERTEX_INPUT,
            AccessFlags::INDEX_BUFFER_READ,
            TextureLayout::ShaderReadOnlyOptimal,
        ),
        ResourceState::IndirectArgument => (
            PipelineStage::DRAW_INDIRECT,
            AccessFlags::INDIRECT_COMMAND_READ,
            TextureLayout::ShaderReadOnlyOptimal,
        ),
        ResourceState::AccelerationStructureRead => (
            PipelineStage::ALL_COMMANDS,
            AccessFlags::SHADER_STORAGE_READ,
            TextureLayout::General,
        ),
        ResourceState::AccelerationStructureBuild => (
            PipelineStage::ALL_COMMANDS,
            AccessFlags::SHADER_STORAGE_WRITE,
            TextureLayout::General,
        ),
        ResourceState::HostReadback => (
            PipelineStage::TRANSFER,
            AccessFlags::TRANSFER_READ,
            TextureLayout::General,
        ),
        ResourceState::Present => (
            PipelineStage::ALL_COMMANDS,
            AccessFlags::NONE,
            TextureLayout::PresentSrc,
        ),
    }
}

/// Translate a semantic RenderGraph buffer state to an RHI buffer state.
pub fn buffer_state_for(state: ResourceState) -> BufferState {
    let (stage, access, _) = rhi_state_parts(state);
    BufferState::new(stage, access)
}

/// Translate a semantic RenderGraph texture state to an RHI texture state.
pub fn texture_state_for(state: ResourceState) -> TextureState {
    let (stage, access, layout) = rhi_state_parts(state);
    TextureState::new(stage, access, layout)
}

/// Translate a semantic RenderGraph texture state using the texture format,
/// mapping inline resolve states to depth/stencil layouts for depth formats.
pub fn texture_state_for_format(state: ResourceState, format: TextureFormat) -> TextureState {
    if format.is_depth_stencil() {
        match state {
            ResourceState::ResolveSource => {
                return TextureState::new(
                    PipelineStage::DEPTH_STENCIL,
                    AccessFlags::DEPTH_STENCIL_READ,
                    TextureLayout::DepthStencilAttachmentOptimal,
                );
            }
            ResourceState::ResolveTarget => {
                return TextureState::new(
                    PipelineStage::DEPTH_STENCIL,
                    AccessFlags::DEPTH_STENCIL_WRITE,
                    TextureLayout::DepthStencilAttachmentOptimal,
                );
            }
            ResourceState::InputAttachment => {
                return TextureState::new(
                    PipelineStage::FRAGMENT_SHADER,
                    AccessFlags::INPUT_ATTACHMENT_READ,
                    TextureLayout::DepthStencilReadOnlyOptimal,
                );
            }
            _ => {}
        }
    }
    texture_state_for(state)
}

/// Pick the first concrete texture format declared by a resource contract.
pub fn preferred_texture_format(desc: &ResourceDesc) -> Option<TextureFormat> {
    desc.formats.first().copied()
}
