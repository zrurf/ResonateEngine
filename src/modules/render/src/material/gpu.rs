use resonate_rhi::{
    AccessFlags, BindingLayoutHandle, BindingResource, BindingSetHandle, BindingSetWrite,
    BufferDesc, BufferHandle, BufferState, BufferUsage, ComputeEncoder, Device, MemoryKind,
    PipelineStage, RenderPassEncoder, RhiError,
};
use thiserror::Error;

use crate::shader::{BindingKindArtifact, ParameterBlockArtifact, ShaderLayoutArtifact};

use super::{MaterialError, MaterialResourceBinding, PackedMaterialParameters};

/// Errors from creating, updating, or binding a GPU material.
#[derive(Debug, Error)]
pub enum MaterialGpuError {
    #[error(transparent)]
    Material(#[from] MaterialError),
    #[error(transparent)]
    Rhi(#[from] RhiError),
}

/// GPU-side material parameter block: one uniform slot buffer plus a binding
/// set populated with reflected material resources.
#[derive(Debug)]
pub struct GpuMaterial {
    buffer: Option<BufferHandle>,
    binding_set: BindingSetHandle,
    group: u32,
    uniform_binding: Option<u32>,
    block_size: u32,
    dynamic_offsets: Vec<u32>,
}

impl GpuMaterial {
    /// Create a material parameter buffer and binding set for one reflected
    /// material `ParameterBlock`.
    pub fn create<F>(
        device: &Device,
        binding_layout: BindingLayoutHandle,
        layout: &ShaderLayoutArtifact,
        block: &ParameterBlockArtifact,
        packed: &PackedMaterialParameters,
        mut resolve: F,
    ) -> Result<Self, MaterialGpuError>
    where
        F: FnMut(&MaterialResourceBinding) -> Result<BindingResource, MaterialError>,
    {
        if packed.data.len() != block.size_bytes as usize {
            return Err(MaterialError::Gpu {
                code: "material.parameter-size".to_string(),
                message: format!(
                    "packed parameter data has {} bytes but layout expects {}",
                    packed.data.len(),
                    block.size_bytes
                ),
            }
            .into());
        }
        let uniform = layout.parameter_block_uniform_binding(block);
        if uniform.is_none() && block.size_bytes != 0 {
            return Err(MaterialError::Gpu {
                code: "material.uniform-binding-missing".to_string(),
                message: format!(
                    "parameter block '{}' has {} bytes of uniform data but no reflected uniform binding",
                    block.name, block.size_bytes
                ),
            }
            .into());
        }
        if uniform.is_some() && block.size_bytes == 0 {
            return Err(MaterialError::Gpu {
                code: "material.parameter-size".to_string(),
                message: format!(
                    "parameter block '{}' has a uniform binding but zero bytes of data",
                    block.name
                ),
            }
            .into());
        }

        let mut created_buffer: Option<BufferHandle> = None;
        let mut created_set: Option<BindingSetHandle> = None;
        let result = (|| -> Result<Self, MaterialGpuError> {
            if uniform.is_some() {
                let buffer = device.create_buffer(BufferDesc {
                    size: u64::from(block.size_bytes),
                    usage: BufferUsage::UNIFORM,
                    memory: MemoryKind::Upload,
                    initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
                })?;
                created_buffer = Some(buffer);
                write_buffer(device, buffer, &packed.data)?;
            }
            let binding_set = device.create_binding_set(binding_layout)?;
            created_set = Some(binding_set);
            let mut writes =
                Vec::with_capacity(packed.resources.len() + usize::from(uniform.is_some()));
            if let (Some(uniform), Some(buffer)) = (uniform, created_buffer) {
                writes.push(BindingSetWrite::new(
                    block.group,
                    uniform.binding,
                    0,
                    BindingResource::Buffer {
                        buffer,
                        offset: 0,
                        size: u64::from(block.size_bytes),
                    },
                ));
            }
            for resource_binding in &packed.resources {
                let resource = resolve(resource_binding)?;
                validate_resource_binding(resource_binding, resource)?;
                writes.push(BindingSetWrite::new(
                    block.group,
                    resource_binding.binding,
                    0,
                    resource,
                ));
            }
            device.update_binding_set(binding_set, &writes)?;
            let dynamic_offsets = uniform
                .filter(|binding| binding.dynamic_offset)
                .map(|_| vec![0])
                .unwrap_or_default();
            Ok(Self {
                buffer: created_buffer,
                binding_set,
                group: block.group,
                uniform_binding: uniform.map(|binding| binding.binding),
                block_size: block.size_bytes,
                dynamic_offsets,
            })
        })();
        if result.is_err() {
            if let Some(set) = created_set {
                let _ = device.destroy_binding_set(set);
            }
            if let Some(buffer) = created_buffer {
                let _ = device.destroy_buffer(buffer);
            }
        }
        result
    }

    pub fn buffer(&self) -> Option<BufferHandle> {
        self.buffer
    }

    pub fn binding_set(&self) -> BindingSetHandle {
        self.binding_set
    }

    pub fn group(&self) -> u32 {
        self.group
    }

    pub fn uniform_binding(&self) -> Option<u32> {
        self.uniform_binding
    }

    pub fn block_size(&self) -> u32 {
        self.block_size
    }

    pub fn dynamic_offsets(&self) -> &[u32] {
        &self.dynamic_offsets
    }

    /// Rewrite the material parameter buffer contents.
    pub fn write_parameters(
        &self,
        device: &Device,
        packed: &PackedMaterialParameters,
    ) -> Result<(), MaterialGpuError> {
        if packed.data.len() != self.block_size as usize {
            return Err(MaterialError::Gpu {
                code: "material.parameter-size".to_string(),
                message: format!(
                    "packed parameter data has {} bytes but material block reserves {}",
                    packed.data.len(),
                    self.block_size
                ),
            }
            .into());
        }
        match self.buffer {
            Some(buffer) => write_buffer(device, buffer, &packed.data)?,
            None if packed.data.is_empty() => {}
            None => {
                return Err(MaterialError::Gpu {
                    code: "material.uniform-binding-missing".to_string(),
                    message: "material has parameter data but no uniform buffer".to_string(),
                }
                .into());
            }
        }
        Ok(())
    }

    pub fn bind<'a>(&self, encoder: &RenderPassEncoder<'a>) -> Result<(), RhiError> {
        encoder.bind_binding_set(self.group, self.binding_set, &self.dynamic_offsets)
    }

    pub fn bind_compute<'a>(&self, encoder: &ComputeEncoder<'a>) -> Result<(), RhiError> {
        encoder.bind_binding_set(self.group, self.binding_set, &self.dynamic_offsets)
    }

    pub fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = device.destroy_binding_set(self.binding_set).err();
        if let Some(buffer) = self.buffer
            && let Err(error) = device.destroy_buffer(buffer)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

fn write_buffer(device: &Device, buffer: BufferHandle, data: &[u8]) -> Result<(), RhiError> {
    let mut mapping = device.map_buffer(buffer, 0, data.len() as u64)?;
    mapping.copy_from_slice(data);
    mapping.flush()
}

fn validate_resource_binding(
    binding: &MaterialResourceBinding,
    resource: BindingResource,
) -> Result<(), MaterialError> {
    let matches = matches!(
        (binding.kind, resource),
        (
            BindingKindArtifact::SampledTexture | BindingKindArtifact::StorageTexture,
            BindingResource::TextureView(_),
        ) | (BindingKindArtifact::Sampler, BindingResource::Sampler(_))
            | (
                BindingKindArtifact::CombinedImageSampler,
                BindingResource::CombinedImageSampler { .. },
            )
            | (
                BindingKindArtifact::UniformBuffer | BindingKindArtifact::StorageBuffer,
                BindingResource::Buffer { .. },
            )
            | (
                BindingKindArtifact::InputAttachment,
                BindingResource::TextureView(_),
            )
    );
    if !matches {
        return Err(MaterialError::Gpu {
            code: "material.resource-type".to_string(),
            message: format!(
                "resolved resource for parameter '{}' has the wrong binding type for {:?}",
                binding.name, binding.kind
            ),
        });
    }
    Ok(())
}
