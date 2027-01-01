//! GPU pass state for the procedural sky and volumetric cloud shaders.

use super::*;

/// Static texture and sampler handles shared by the three volumetric cloud
/// passes. Dynamic graph targets (depth, history, cloud result) are bound
/// separately through [`CloudPassState::update_dynamic_texture`].
pub(super) struct CloudStaticResources {
    pub(super) shape_view: TextureViewHandle,
    pub(super) detail_view: TextureViewHandle,
    pub(super) weather_view: TextureViewHandle,
    pub(super) scatter_view: TextureViewHandle,
    pub(super) placeholder_view: TextureViewHandle,
    pub(super) linear_sampler: SamplerHandle,
    pub(super) nearest_sampler: SamplerHandle,
}

/// One volumetric cloud pass: shader modules, pipeline layout and the rotating
/// parameter-block slots that hold the reflected `cloudParams` block.
pub(super) struct CloudPassState {
    pub(super) vertex_module: ShaderModuleHandle,
    pub(super) fragment_module: ShaderModuleHandle,
    pub(super) pipeline_layout: PipelineLayoutHandle,
    pub(super) params_block: ParameterBlockArtifact,
    pub(super) slots: Vec<GpuMaterial>,
    /// Reflected binding numbers of the graph-target texture fields.
    pub(super) dynamic_bindings: Vec<(String, u32)>,
}

impl CloudPassState {
    pub(super) fn write_parameters(
        &self,
        device: &Device,
        slot: usize,
        data: Vec<u8>,
    ) -> Result<(), RhiError> {
        let material = self.slots.get(slot).ok_or_else(|| {
            RhiError::InvalidArgument(format!("cloud parameter slot {slot} is out of range"))
        })?;
        material
            .write_parameters(
                device,
                &PackedMaterialParameters {
                    data,
                    resources: Vec::new(),
                },
            )
            .map_err(|error| match error {
                MaterialGpuError::Rhi(error) => error,
                other => RhiError::InvalidArgument(other.to_string()),
            })
    }

    pub(super) fn bind(
        &self,
        encoder: &RenderPassEncoder<'_>,
        slot: usize,
    ) -> Result<(), RhiError> {
        let material = self.slots.get(slot).ok_or_else(|| {
            RhiError::InvalidArgument(format!("cloud parameter slot {slot} is out of range"))
        })?;
        material.bind(encoder)
    }

    pub(super) fn update_dynamic_texture(
        &self,
        device: &Device,
        name: &str,
        view: TextureViewHandle,
    ) -> Result<(), RhiError> {
        let Some((_, binding)) = self
            .dynamic_bindings
            .iter()
            .find(|(field, _)| field == name)
        else {
            return Ok(());
        };
        let writes = [BindingSetWrite::new(
            self.params_block.group,
            *binding,
            0,
            BindingResource::TextureView(view),
        )];
        for slot in &self.slots {
            device.update_binding_set(slot.binding_set(), &writes)?;
        }
        Ok(())
    }

    pub(super) fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        for slot in self.slots {
            record_error(&mut first_error, slot.destroy(device));
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// Resolve one reflected cloud parameter resource to its static binding.
///
/// Graph-target textures start bound to the neutral placeholder view and are
/// updated every frame from the active graph resources; samplers stay constant.
pub(super) fn resolve_cloud_resource(
    binding: &MaterialResourceBinding,
    resources: &CloudStaticResources,
) -> Result<BindingResource, MaterialError> {
    let resolved = match binding.name.as_str() {
        "shapeNoise" => BindingResource::TextureView(resources.shape_view),
        "detailNoise" => BindingResource::TextureView(resources.detail_view),
        "weatherMap" => BindingResource::TextureView(resources.weather_view),
        "scatterLut" => BindingResource::TextureView(resources.scatter_view),
        "sceneDepth" | "cloudHistory" | "cloudSource" => {
            BindingResource::TextureView(resources.placeholder_view)
        }
        "shapeNoiseSampler"
        | "detailNoiseSampler"
        | "weatherSampler"
        | "scatterSampler"
        | "cloudHistorySampler"
        | "cloudSourceSampler" => BindingResource::Sampler(resources.linear_sampler),
        "sceneDepthSampler" => BindingResource::Sampler(resources.nearest_sampler),
        other => {
            return Err(MaterialError::Gpu {
                code: "cloud.parameter-resource".to_string(),
                message: format!(
                    "volumetric cloud parameter block '{CLOUD_PARAMS_BLOCK}' declares unknown resource field '{other}'"
                ),
            });
        }
    };
    Ok(resolved)
}

/// Fullscreen procedural-sky shader state: a frame-view block plus a sky
/// parameter block, each rotated across recorded frames like the scene pass.
pub(super) struct SkyShaderState {
    pub(super) vertex_module: ShaderModuleHandle,
    pub(super) fragment_module: ShaderModuleHandle,
    pub(super) pipeline_layout: PipelineLayoutHandle,
    pub(super) frame_view: FrameViewResources,
    pub(super) params_block: ParameterBlockArtifact,
    pub(super) params_slots: Vec<GpuMaterial>,
}

impl SkyShaderState {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare(
        &mut self,
        device: &Device,
        view: &crate::extract::RenderView,
        grid: ClusterGrid,
        viewport: ViewportExtent,
        tint: [f32; 4],
        exposure: f32,
        params: &SkyParameters,
    ) -> Result<usize, RhiError> {
        let slot = self
            .frame_view
            .prepare_next(device, view, grid, viewport, tint, exposure, None)?;
        debug_assert!(slot < self.params_slots.len());
        let data = encode_sky_parameters(&self.params_block, params, &view.view_proj)
            .map_err(|error| RhiError::InvalidArgument(error.to_string()))?;
        self.params_slots[slot]
            .write_parameters(
                device,
                &PackedMaterialParameters {
                    data,
                    resources: Vec::new(),
                },
            )
            .map_err(|error| match error {
                MaterialGpuError::Rhi(error) => error,
                other => RhiError::InvalidArgument(other.to_string()),
            })?;
        Ok(slot)
    }

    pub(super) fn bind(
        &self,
        encoder: &RenderPassEncoder<'_>,
        slot: usize,
    ) -> Result<(), RhiError> {
        self.frame_view.bind_slot(encoder, slot)?;
        self.params_slots[slot].bind(encoder)
    }

    /// Rebind one optional resource field on every parameter slot. Cooked
    /// shaders that predate the field simply skip the update.
    pub(super) fn update_resource(
        &self,
        device: &Device,
        name: &str,
        resource: BindingResource,
    ) -> Result<(), RhiError> {
        let Some(binding) = self
            .params_block
            .fields
            .iter()
            .find(|field| field.name == name)
            .and_then(|field| field.binding)
        else {
            return Ok(());
        };
        let writes = [BindingSetWrite::new(
            self.params_block.group,
            binding,
            0,
            resource,
        )];
        for slot in &self.params_slots {
            device.update_binding_set(slot.binding_set(), &writes)?;
        }
        Ok(())
    }

    pub(super) fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        for slot in self.params_slots {
            record_error(&mut first_error, slot.destroy(device));
        }
        record_error(&mut first_error, self.frame_view.destroy(device));
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}
