//! Scene frame-view uniform slots shared by forward and sky passes.

use super::*;

pub(crate) struct FrameViewResources {
    pub(super) slots: [GpuMaterial; FORWARD_SCENE_FRAME_VIEW_SLOTS],
    pub(super) layout: FrameViewLayout,
    pub(super) cursor: usize,
    /// `[ibl enabled, max prefiltered mip, 0, 0]` written when the shader
    /// declares the optional captured-environment field.
    pub(super) environment: [f32; 4],
    /// `[cloud shadows enabled, 0, shadow region, 0]` written when the shader
    /// declares the optional cloud field.
    pub(super) cloud: [f32; 4],
    /// `[ssao enabled, radius, intensity, 0]` written when the shader declares
    /// the optional SSAO field.
    pub(super) ssao: [f32; 4],
}

impl FrameViewResources {
    pub(crate) fn create(
        device: &Device,
        binding_layout: BindingLayoutHandle,
        shader_layout: &ShaderLayoutArtifact,
        block: &ParameterBlockArtifact,
        layout: FrameViewLayout,
    ) -> Result<Self, SceneRendererError> {
        let empty = PackedMaterialParameters {
            data: vec![0u8; block.size_bytes as usize],
            resources: Vec::new(),
        };
        let mut slots: Vec<GpuMaterial> = Vec::with_capacity(FORWARD_SCENE_FRAME_VIEW_SLOTS);
        for _ in 0..FORWARD_SCENE_FRAME_VIEW_SLOTS {
            match GpuMaterial::create(
                device,
                binding_layout,
                shader_layout,
                block,
                &empty,
                |binding| {
                    Err(MaterialError::Gpu {
                        code: "scene.frame-view-resource".to_string(),
                        message: format!(
                            "frameView block '{}' must not declare resource field '{}'",
                            block.name, binding.name
                        ),
                    })
                },
            ) {
                Ok(slot) => slots.push(slot),
                Err(error) => {
                    for slot in slots {
                        let _ = slot.destroy(device);
                    }
                    return Err(error.into());
                }
            }
        }
        let slots: [GpuMaterial; FORWARD_SCENE_FRAME_VIEW_SLOTS] = slots
            .try_into()
            .expect("created exactly FORWARD_SCENE_FRAME_VIEW_SLOTS slots");
        Ok(Self {
            slots,
            layout,
            cursor: 0,
            environment: [0.0; 4],
            cloud: [0.0; 4],
            ssao: [0.0; 4],
        })
    }

    /// Select the captured-environment path for every following frame-view
    /// encode. `max_lod` is the widest prefiltered mip the surface shader may
    /// sample for its diffuse and rough specular lookups.
    pub(crate) fn set_environment(&mut self, enabled: bool, max_lod: f32) {
        self.environment = [
            if enabled { 1.0 } else { 0.0 },
            if max_lod.is_finite() {
                max_lod.max(0.0)
            } else {
                0.0
            },
            0.0,
            0.0,
        ];
    }

    /// Enable the cloud shadow sample for every following frame-view encode.
    /// `region` is the world-space extent covered by the shadow map; a disabled
    /// state writes zero so the shader keeps the factor at 1.0.
    pub(crate) fn set_cloud_shadows(&mut self, enabled: bool, strength: f32, region: f32) {
        let occlusion = self.cloud[3];
        self.cloud = [
            if enabled { 1.0 } else { 0.0 },
            if strength.is_finite() {
                strength.max(0.0)
            } else {
                0.0
            },
            if region.is_finite() {
                region.max(1.0)
            } else {
                1.0
            },
            occlusion,
        ];
    }

    /// Strength of the cloud shadow applied to the environment/IBL term.
    pub(crate) fn set_cloud_occlusion(&mut self, occlusion: f32) {
        self.cloud[3] = if occlusion.is_finite() {
            occlusion.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Enable the blurred-AO sample for every following frame-view encode.
    /// Disabled writes zero so the forward shader keeps the factor at 1.0 and
    /// never samples the placeholder descriptor.
    pub(crate) fn set_ssao(&mut self, enabled: bool, radius: f32, intensity: f32) {
        self.ssao = [
            if enabled { 1.0 } else { 0.0 },
            if radius.is_finite() {
                radius.max(0.0)
            } else {
                0.0
            },
            if intensity.is_finite() {
                intensity.max(0.0)
            } else {
                0.0
            },
            0.0,
        ];
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_next(
        &mut self,
        device: &Device,
        view: &crate::extract::RenderView,
        grid: ClusterGrid,
        viewport: ViewportExtent,
        tint: [f32; 4],
        exposure: f32,
        jittered_view_proj: Option<resonate_math::Mat4>,
    ) -> Result<usize, RhiError> {
        let slot = self.cursor;
        self.cursor = (self.cursor + 1) % self.slots.len();
        let packed = PackedMaterialParameters {
            data: self.layout.encode_with_view_proj(
                view,
                jittered_view_proj.unwrap_or(view.view_proj),
                grid,
                viewport,
                tint,
                exposure,
                self.environment,
                self.cloud,
                self.ssao,
            ),
            resources: Vec::new(),
        };
        self.slots[slot]
            .write_parameters(device, &packed)
            .map_err(|error| match error {
                MaterialGpuError::Rhi(error) => error,
                other => RhiError::InvalidArgument(other.to_string()),
            })?;
        Ok(slot)
    }

    pub(crate) fn bind_slot(
        &self,
        encoder: &RenderPassEncoder<'_>,
        slot: usize,
    ) -> Result<(), RhiError> {
        self.slots[slot].bind(encoder)
    }

    pub(crate) fn destroy(self, device: &Device) -> Result<(), RhiError> {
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
