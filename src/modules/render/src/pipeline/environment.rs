//! Static capture and prefiltering of the procedural sky into an environment.
//!
//! The forward pipeline's IBL variant samples a captured environment instead of
//! re-evaluating the analytic sky per pixel. This module owns that capture: it
//! renders the same `skyRadiance` function used by the visible sky into an
//! equirectangular HDR texture, then builds the roughness mip chain with a
//! fullscreen prefilter pass.
//!
//! The capture runs once at startup on the GPU (a single command list, then a
//! fence wait), so the first submitted frame already has valid environment
//! data. The sky parameters are static in the preview; a future runtime change
//! calls [`SkyEnvironmentCapture::capture`] again instead of capturing every
//! frame, which keeps the steady-state cost at zero.

use resonate_rhi::{
    AccessFlags, AttachmentLoadOp, AttachmentStoreOp, Barrier, BarrierFlags, BindingLayoutHandle,
    BindingResource, BindingSetHandle, BindingSetWrite, ClearColorValue, ColorAttachmentDesc,
    ColorTargetState, CommandListHandle, CommandPoolDesc, CullMode, Device, DynamicState,
    FilterMode, FramebufferAttachment, FramebufferDesc, FramebufferHandle, GraphicsPipelineDesc,
    GraphicsPipelineHandle, MemoryKind, PipelineLayoutHandle, PipelineStage, QueueHandle,
    QueueKind, Rect2D, RenderPassBeginInfo, RenderPassDesc, RenderPassHandle, RhiError,
    SamplerDesc, SamplerHandle, ShaderModuleHandle, ShaderStageFlags, SubresourceRange,
    TextureAspect, TextureBarrier, TextureDesc, TextureDimension, TextureFormat, TextureHandle,
    TextureLayout, TextureState, TextureUsage, TextureViewDesc, TextureViewHandle, TextureViewType,
    Viewport,
};

use crate::extract::RenderView;
use crate::graph::ViewportExtent;
use crate::material::{GpuMaterial, MaterialError, MaterialGpuError, PackedMaterialParameters};
use crate::pipeline_cache::RenderPipelineCache;
use crate::shader::{
    BindingKindArtifact, CookedShader, ParameterBlockArtifact, ShaderLayoutArtifact,
    ShaderStageKind,
};
use crate::texture::{GpuTextureCache, RawTexture};

use super::atmosphere::{ATMOSPHERE_SKY_VIEW_ASSET_ID, ATMOSPHERE_TRANSMITTANCE_ASSET_ID};
use super::lighting::ClusterGrid;
use super::scene::{
    FORWARD_SCENE_FRAME_VIEW_SLOTS, FrameViewResources, SKY_PARAMS_BLOCK, SceneRendererError,
    SkyParameters, SkyStaticResources, encode_sky_parameters, resolve_sky_resource,
    sky_parameter_resources, validate_sky_parameter_block,
};
use super::scene_bindings::{
    FrameViewLayout, SCENE_FRAME_VIEW_BLOCK, SceneSamplerBinding, SceneTextureBinding,
};

/// Reflected name of the prefilter source texture.
pub const SKY_PREFILTER_TEXTURE_BINDING: &str = "sourceEnvironment";
/// Reflected name of the prefilter source sampler.
pub const SKY_PREFILTER_SAMPLER_BINDING: &str = "sourceSampler";
/// Byte size of the prefilter push constant block: roughness plus padding.
pub const SKY_PREFILTER_PUSH_BYTES: u32 = 16;

/// Capture resolution and mip count of the environment map.
///
/// The map is equirectangular, so the height is half the width. The mip chain
/// ends at 2x1, keeping every level at least two texels wide so linear
/// filtering never degenerates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkyEnvironmentDesc {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
}

impl SkyEnvironmentDesc {
    pub const fn new(width: u32, height: u32, mip_levels: u32) -> Self {
        Self {
            width,
            height,
            mip_levels,
        }
    }

    /// Quality-tier capture size: low-end devices capture 64x32 with 6 mips,
    /// main/high tiers capture 128x64 with 7 mips.
    pub const fn for_quality(quality: super::ForwardQuality) -> Self {
        match quality {
            super::ForwardQuality::Low => Self::new(64, 32, 6),
            super::ForwardQuality::Main | super::ForwardQuality::High => Self::new(128, 64, 7),
        }
    }

    /// Texel extent of one mip level.
    pub const fn mip_extent(&self, level: u32) -> (u32, u32) {
        let width = self.width >> level;
        let height = self.height >> level;
        (
            if width == 0 { 1 } else { width },
            if height == 0 { 1 } else { height },
        )
    }
}

/// GPU resources of the captured environment map.
#[derive(Debug, Clone, Copy)]
pub struct SkyEnvironment {
    pub texture: TextureHandle,
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
}

struct EnvironmentPipelines {
    render_pass: RenderPassHandle,
    capture: GraphicsPipelineHandle,
    prefilter: GraphicsPipelineHandle,
}

/// Creates and owns the captured environment map and its prefilter mip chain.
pub struct SkyEnvironmentCapture {
    cache: RenderPipelineCache,
    desc: SkyEnvironmentDesc,
    pipelines: EnvironmentPipelines,
    frame_view: FrameViewResources,
    params_block: ParameterBlockArtifact,
    params_slots: Vec<GpuMaterial>,
    prefilter_layout: BindingLayoutHandle,
    sampler: SamplerHandle,
    texture_group: u32,
    texture_binding: u32,
    sampler_group: u32,
    sampler_binding: u32,
    push_stages: ShaderStageFlags,
    parameters: SkyParameters,
    environment: Option<SkyEnvironment>,
    /// Owned LUT uploads used when the capture shader samples the atmosphere.
    atmosphere_cache: GpuTextureCache,
    /// Fallback placeholder bound when no atmosphere LUTs were supplied.
    placeholder_texture: Option<TextureHandle>,
    placeholder_view: Option<TextureViewHandle>,
    placeholder_sampler: Option<SamplerHandle>,
    placeholder_ready: bool,
    atmosphere_uploaded: bool,
    params_group: u32,
    transmittance_binding: Option<u32>,
    sky_view_binding: Option<u32>,
    sky_view_sampler_binding: Option<u32>,
    transmittance_sampler_binding: Option<u32>,
}

impl SkyEnvironmentCapture {
    /// Build the capture/prefilter pipelines from cooked sky shaders.
    ///
    /// `vertex` and `capture_fragment` must share the frame-view/sky-parameter
    /// contract of the visible sky shader; `prefilter_vertex`/`prefilter_fragment`
    /// form a self-contained fullscreen pass with one sampled texture.
    pub fn new(
        device: &Device,
        vertex: &CookedShader,
        capture_fragment: &CookedShader,
        prefilter_vertex: &CookedShader,
        prefilter_fragment: &CookedShader,
        desc: SkyEnvironmentDesc,
    ) -> Result<Self, SceneRendererError> {
        let mut cache = RenderPipelineCache::new();
        match Self::build(
            device,
            &mut cache,
            vertex,
            capture_fragment,
            prefilter_vertex,
            prefilter_fragment,
            desc,
        ) {
            Ok(capture) => Ok(capture),
            Err(error) => {
                let _ = cache.destroy(device);
                Err(error)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        device: &Device,
        cache: &mut RenderPipelineCache,
        vertex: &CookedShader,
        capture_fragment: &CookedShader,
        prefilter_vertex: &CookedShader,
        prefilter_fragment: &CookedShader,
        desc: SkyEnvironmentDesc,
    ) -> Result<Self, SceneRendererError> {
        if vertex.stage != ShaderStageKind::Vertex {
            return Err(SceneRendererError::Environment(
                "sky environment capture requires a vertex shader".to_string(),
            ));
        }
        if capture_fragment.stage != ShaderStageKind::Fragment {
            return Err(SceneRendererError::Environment(
                "sky environment capture fragment shader has the wrong stage".to_string(),
            ));
        }
        if prefilter_vertex.stage != ShaderStageKind::Vertex
            || prefilter_fragment.stage != ShaderStageKind::Fragment
        {
            return Err(SceneRendererError::Environment(
                "sky prefilter shader pair must contain vertex and fragment stages".to_string(),
            ));
        }
        if desc.mip_levels == 0 || desc.width == 0 || desc.height == 0 {
            return Err(SceneRendererError::Environment(
                "sky environment capture size must be non-zero".to_string(),
            ));
        }

        // Capture pass: same frame-view and sky parameter blocks as the visible
        // sky, so the captured radiance matches what the sky pass draws.
        let capture_layout =
            ShaderLayoutArtifact::merge(&[&vertex.layout, &capture_fragment.layout])?;
        let frame_view_block = capture_layout
            .parameter_blocks
            .iter()
            .find(|block| block.name == SCENE_FRAME_VIEW_BLOCK)
            .cloned()
            .ok_or_else(|| {
                SceneRendererError::Environment(format!(
                    "sky capture shader is missing the '{SCENE_FRAME_VIEW_BLOCK}' block"
                ))
            })?;
        let frame_view_layout = FrameViewLayout::from_block(&frame_view_block)?;
        let params_block = capture_layout
            .parameter_blocks
            .iter()
            .find(|block| block.name == SKY_PARAMS_BLOCK)
            .cloned()
            .ok_or_else(|| {
                SceneRendererError::Environment(format!(
                    "sky capture shader is missing the '{SKY_PARAMS_BLOCK}' block"
                ))
            })?;
        if capture_layout
            .parameter_block_uniform_binding(&params_block)
            .is_none()
        {
            return Err(SceneRendererError::Environment(format!(
                "sky capture block '{SKY_PARAMS_BLOCK}' has no reflected uniform binding"
            )));
        }
        validate_sky_parameter_block(&params_block)?;
        let capture_binding_layout =
            cache.binding_layout(device, capture_layout.to_rhi_binding_layout())?;
        let capture_pipeline_layout = cache.pipeline_layout(
            device,
            capture_layout.to_rhi_pipeline_layout(capture_binding_layout),
        )?;
        let vertex_module = cache.shader_module(device, vertex.to_rhi_shader_module_desc()?)?;
        let capture_module =
            cache.shader_module(device, capture_fragment.to_rhi_shader_module_desc()?)?;

        // Prefilter pass: one sampled equirect map, one sampler, one push
        // constant. It convolves the already captured levels instead of
        // re-evaluating the sky formula.
        let prefilter_layout =
            ShaderLayoutArtifact::merge(&[&prefilter_vertex.layout, &prefilter_fragment.layout])?;
        let prefilter_texture =
            resolve_pass_texture(&prefilter_layout, SKY_PREFILTER_TEXTURE_BINDING)?;
        let prefilter_sampler =
            resolve_pass_sampler(&prefilter_layout, SKY_PREFILTER_SAMPLER_BINDING)?;
        let push_stages = prefilter_layout.push_constant_stages(0, SKY_PREFILTER_PUSH_BYTES);
        if !push_stages.contains(ShaderStageFlags::FRAGMENT) {
            return Err(SceneRendererError::Environment(format!(
                "sky prefilter shader must declare a {SKY_PREFILTER_PUSH_BYTES}-byte fragment push constant block"
            )));
        }
        let prefilter_binding_layout =
            cache.binding_layout(device, prefilter_layout.to_rhi_binding_layout())?;
        let prefilter_pipeline_layout = cache.pipeline_layout(
            device,
            prefilter_layout.to_rhi_pipeline_layout(prefilter_binding_layout),
        )?;
        let prefilter_vertex_module =
            cache.shader_module(device, prefilter_vertex.to_rhi_shader_module_desc()?)?;
        let prefilter_fragment_module =
            cache.shader_module(device, prefilter_fragment.to_rhi_shader_module_desc()?)?;

        // One render pass description for every level: a single half-float
        // color attachment cleared per pass and stored for the next filter.
        let render_pass = device.create_render_pass(RenderPassDesc {
            color_attachments: vec![ColorAttachmentDesc {
                format: TextureFormat::Rgba16Float,
                sample_count: 1,
                load_op: AttachmentLoadOp::Clear,
                store_op: AttachmentStoreOp::Store,
            }],
            depth_stencil: None,
            input_attachments: Vec::new(),
            resolve_attachments: Vec::new(),
            subpass_count: 1,
            subpass_dependencies: Vec::new(),
            subpass_attachments: Vec::new(),
        })?;
        let capture = match create_environment_pipeline(
            cache,
            device,
            capture_pipeline_layout,
            vertex_module,
            capture_module,
            render_pass,
        ) {
            Ok(pipeline) => pipeline,
            Err(error) => {
                let _ = device.destroy_render_pass(render_pass);
                return Err(error.into());
            }
        };
        let prefilter = match create_environment_pipeline(
            cache,
            device,
            prefilter_pipeline_layout,
            prefilter_vertex_module,
            prefilter_fragment_module,
            render_pass,
        ) {
            Ok(pipeline) => pipeline,
            Err(error) => {
                let _ = device.destroy_render_pass(render_pass);
                return Err(error.into());
            }
        };

        let frame_view = FrameViewResources::create(
            device,
            capture_binding_layout,
            &capture_layout,
            &frame_view_block,
            frame_view_layout,
        )?;
        let resources = sky_parameter_resources(&params_block);
        let mut params_slots = Vec::with_capacity(FORWARD_SCENE_FRAME_VIEW_SLOTS);
        let mut placeholder = CapturePlaceholder::default();
        let static_resources = if resources.is_empty() {
            None
        } else {
            let texture = match device.create_texture(TextureDesc {
                dimension: TextureDimension::D2,
                width: 1,
                height: 1,
                depth_or_layers: 1,
                mip_levels: 1,
                sample_count: 1,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsage::SAMPLED,
                memory: MemoryKind::DeviceLocal,
                initial_state: TextureState::new(
                    PipelineStage::NONE,
                    AccessFlags::NONE,
                    TextureLayout::Undefined,
                ),
            }) {
                Ok(texture) => texture,
                Err(error) => {
                    destroy_partial(
                        device,
                        frame_view,
                        params_slots,
                        &mut placeholder,
                        render_pass,
                    );
                    return Err(error.into());
                }
            };
            placeholder.texture = Some(texture);
            let view = match device.create_texture_view(TextureViewDesc {
                texture,
                view_type: TextureViewType::D2,
                format: None,
                aspect: TextureAspect::Color,
                base_mip_level: 0,
                mip_level_count: 1,
                base_array_layer: 0,
                array_layer_count: 1,
            }) {
                Ok(view) => view,
                Err(error) => {
                    destroy_partial(
                        device,
                        frame_view,
                        params_slots,
                        &mut placeholder,
                        render_pass,
                    );
                    return Err(error.into());
                }
            };
            placeholder.view = Some(view);
            let linear_sampler = match device.create_sampler(SamplerDesc {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: FilterMode::Linear,
                address_u: resonate_rhi::AddressMode::ClampToEdge,
                address_v: resonate_rhi::AddressMode::ClampToEdge,
                address_w: resonate_rhi::AddressMode::ClampToEdge,
                ..SamplerDesc::default()
            }) {
                Ok(sampler) => sampler,
                Err(error) => {
                    destroy_partial(
                        device,
                        frame_view,
                        params_slots,
                        &mut placeholder,
                        render_pass,
                    );
                    return Err(error.into());
                }
            };
            placeholder.sampler = Some(linear_sampler);
            Some(SkyStaticResources {
                transmittance_view: view,
                sky_view_view: view,
                linear_sampler,
            })
        };
        let transmittance_binding = params_block
            .fields
            .iter()
            .find(|field| field.name == "transmittanceLut")
            .and_then(|field| field.binding);
        let sky_view_binding = params_block
            .fields
            .iter()
            .find(|field| field.name == "skyViewLut")
            .and_then(|field| field.binding);
        let sky_view_sampler_binding = params_block
            .fields
            .iter()
            .find(|field| field.name == "skyViewSampler")
            .and_then(|field| field.binding);
        let transmittance_sampler_binding = params_block
            .fields
            .iter()
            .find(|field| field.name == "transmittanceSampler")
            .and_then(|field| field.binding);
        let packed = PackedMaterialParameters {
            data: vec![0u8; params_block.size_bytes as usize],
            resources,
        };
        let mut slot_error = None;
        for _ in 0..FORWARD_SCENE_FRAME_VIEW_SLOTS {
            match GpuMaterial::create(
                device,
                capture_binding_layout,
                &capture_layout,
                &params_block,
                &packed,
                |binding| match &static_resources {
                    Some(resources) => resolve_sky_resource(binding, resources),
                    None => Err(MaterialError::Gpu {
                        code: "sky.environment-resource".to_string(),
                        message: format!(
                            "sky capture parameter block declares resource field '{}' without atmosphere resources",
                            binding.name
                        ),
                    }),
                },
            ) {
                Ok(slot) => params_slots.push(slot),
                Err(error) => {
                    slot_error = Some(error);
                    break;
                }
            }
        }
        if let Some(error) = slot_error {
            destroy_partial(
                device,
                frame_view,
                params_slots,
                &mut placeholder,
                render_pass,
            );
            return Err(error.into());
        }
        let sampler = match device.create_sampler(SamplerDesc {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            address_u: resonate_rhi::AddressMode::Repeat,
            address_v: resonate_rhi::AddressMode::ClampToEdge,
            address_w: resonate_rhi::AddressMode::ClampToEdge,
            ..SamplerDesc::default()
        }) {
            Ok(sampler) => sampler,
            Err(error) => {
                destroy_partial(
                    device,
                    frame_view,
                    params_slots,
                    &mut placeholder,
                    render_pass,
                );
                return Err(error.into());
            }
        };
        let params_group = params_block.group;
        Ok(Self {
            cache: std::mem::take(cache),
            desc,
            pipelines: EnvironmentPipelines {
                render_pass,
                capture,
                prefilter,
            },
            frame_view,
            params_block,
            params_slots,
            prefilter_layout: prefilter_binding_layout,
            sampler,
            texture_group: prefilter_texture.group,
            texture_binding: prefilter_texture.binding,
            sampler_group: prefilter_sampler.group,
            sampler_binding: prefilter_sampler.binding,
            push_stages,
            parameters: SkyParameters::default(),
            environment: None,
            atmosphere_cache: GpuTextureCache::new(),
            placeholder_texture: placeholder.texture,
            placeholder_view: placeholder.view,
            placeholder_sampler: placeholder.sampler,
            placeholder_ready: false,
            atmosphere_uploaded: false,
            params_group,
            transmittance_binding,
            sky_view_binding,
            sky_view_sampler_binding,
            transmittance_sampler_binding,
        })
    }

    /// Override the sky tunables used by the next capture.
    pub fn set_parameters(&mut self, parameters: SkyParameters) {
        let mut parameters = parameters;
        if parameters.atmosphere_enabled
            && self.sky_view_binding.is_some()
            && !self.atmosphere_uploaded
        {
            parameters.atmosphere_enabled = false;
        }
        self.parameters = parameters;
    }

    /// Upload the atmosphere LUTs and bind them into every capture parameter
    /// slot. Must run before [`Self::capture`] when the sky parameters enable
    /// the atmosphere path; without it the capture keeps the placeholder and
    /// falls back to the analytic gradient sky.
    pub fn set_atmosphere_luts(
        &mut self,
        device: &Device,
        queue: QueueHandle,
        transmittance: &RawTexture,
        sky_view: &RawTexture,
    ) -> Result<(), SceneRendererError> {
        self.atmosphere_cache.upload(
            device,
            queue,
            ATMOSPHERE_TRANSMITTANCE_ASSET_ID,
            transmittance,
        )?;
        self.atmosphere_cache
            .upload(device, queue, ATMOSPHERE_SKY_VIEW_ASSET_ID, sky_view)?;
        let linear_sampler = self.atmosphere_cache.sampler(
            device,
            SamplerDesc {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: FilterMode::Linear,
                address_u: resonate_rhi::AddressMode::ClampToEdge,
                address_v: resonate_rhi::AddressMode::ClampToEdge,
                address_w: resonate_rhi::AddressMode::ClampToEdge,
                ..SamplerDesc::default()
            },
        )?;
        let sky_view_view = self
            .atmosphere_cache
            .texture(ATMOSPHERE_SKY_VIEW_ASSET_ID)
            .ok_or_else(|| {
                SceneRendererError::Environment(
                    "atmosphere sky-view texture is missing after upload".to_string(),
                )
            })?
            .view;
        let transmittance_view = self
            .atmosphere_cache
            .texture(ATMOSPHERE_TRANSMITTANCE_ASSET_ID)
            .ok_or_else(|| {
                SceneRendererError::Environment(
                    "atmosphere transmittance texture is missing after upload".to_string(),
                )
            })?
            .view;
        let update = |binding: Option<u32>, resource: BindingResource| -> Result<(), RhiError> {
            let Some(binding) = binding else {
                return Ok(());
            };
            let writes = [BindingSetWrite::new(
                self.params_group,
                binding,
                0,
                resource,
            )];
            for slot in &self.params_slots {
                device.update_binding_set(slot.binding_set(), &writes)?;
            }
            Ok(())
        };
        update(
            self.transmittance_binding,
            BindingResource::TextureView(transmittance_view),
        )?;
        update(
            self.sky_view_binding,
            BindingResource::TextureView(sky_view_view),
        )?;
        update(
            self.transmittance_sampler_binding,
            BindingResource::Sampler(linear_sampler),
        )?;
        update(
            self.sky_view_sampler_binding,
            BindingResource::Sampler(linear_sampler),
        )?;
        self.atmosphere_uploaded = true;
        Ok(())
    }

    /// Replace the baked sky-view LUT in the capture parameter slots.
    ///
    /// The transmittance LUT stays untouched. Capture parameter slots are only
    /// referenced by the synchronous capture command list, which is destroyed
    /// after its fence wait, so this can run between captures. The caller must
    /// still drain main-render frames before calling [`Self::capture`] again,
    /// because the re-capture overwrites the environment texture they sample.
    pub fn update_atmosphere_sky_view(
        &mut self,
        device: &Device,
        queue: QueueHandle,
        sky_view: &RawTexture,
    ) -> Result<(), SceneRendererError> {
        if !self.atmosphere_uploaded {
            return Err(SceneRendererError::Environment(
                "atmosphere LUTs are not initialized".to_string(),
            ));
        }
        let previous = self.atmosphere_cache.upload_deferred(
            device,
            queue,
            ATMOSPHERE_SKY_VIEW_ASSET_ID,
            sky_view,
        )?;
        let sky_view_view = self
            .atmosphere_cache
            .texture(ATMOSPHERE_SKY_VIEW_ASSET_ID)
            .ok_or_else(|| {
                SceneRendererError::Environment(
                    "atmosphere sky-view texture is missing after upload".to_string(),
                )
            })?
            .view;
        let update_result = (|| -> Result<(), RhiError> {
            let Some(binding) = self.sky_view_binding else {
                return Ok(());
            };
            let writes = [BindingSetWrite::new(
                self.params_group,
                binding,
                0,
                BindingResource::TextureView(sky_view_view),
            )];
            for slot in &self.params_slots {
                device.update_binding_set(slot.binding_set(), &writes)?;
            }
            Ok(())
        })();
        match update_result {
            Ok(()) => {
                if let Some(previous) = previous {
                    GpuTextureCache::destroy_texture(device, previous)?;
                }
                Ok(())
            }
            Err(error) => {
                if let Some(previous) = previous {
                    let _ = GpuTextureCache::destroy_texture(device, previous);
                }
                Err(error.into())
            }
        }
    }

    /// Current capture resolution and mip count.
    pub fn desc(&self) -> SkyEnvironmentDesc {
        self.desc
    }

    /// Current captured environment, if a capture has completed.
    pub fn environment(&self) -> Option<SkyEnvironment> {
        self.environment
    }

    /// Capture the sky and rebuild the prefilter mip chain synchronously.
    ///
    /// The command list is recorded and waited on, so the environment is fully
    /// initialized when this returns. Callers repeat this only when the sky
    /// parameters or sun change, never per frame.
    pub fn capture(
        &mut self,
        device: &Device,
        queue: QueueHandle,
        view: &RenderView,
    ) -> Result<SkyEnvironment, SceneRendererError> {
        let already_captured = self.environment.is_some();
        let environment = match self.environment {
            Some(environment) => environment,
            None => {
                let environment = self.create_environment_texture(device)?;
                self.environment = Some(environment);
                environment
            }
        };
        let viewport = ViewportExtent {
            width: self.desc.width,
            height: self.desc.height,
        };
        let grid = ClusterGrid::for_viewport(viewport);
        let slot = self
            .frame_view
            .prepare_next(device, view, grid, viewport, [0.0; 4], 1.0, None)?;
        let data = encode_sky_parameters(&self.params_block, &self.parameters, &view.view_proj)?;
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

        let pool = device.create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })?;
        let list = match device.create_command_list(pool) {
            Ok(list) => list,
            Err(error) => {
                let _ = device.destroy_command_pool(pool);
                return Err(error.into());
            }
        };
        let mut targets = Vec::with_capacity(self.desc.mip_levels as usize);
        let mut sources = Vec::with_capacity(self.desc.mip_levels.saturating_sub(1) as usize);
        let mut prefilter_sets =
            Vec::with_capacity(self.desc.mip_levels.saturating_sub(1) as usize);
        let mut setup_error = None;
        // The prefilter descriptor sets are built before recording: the RHI
        // rejects descriptor writes while a recording list references the set,
        // and each level needs a different source mip view anyway.
        for source_level in 0..self.desc.mip_levels.saturating_sub(1) {
            let view = match device.create_texture_view(TextureViewDesc {
                texture: environment.texture,
                view_type: TextureViewType::D2,
                format: None,
                aspect: TextureAspect::Color,
                base_mip_level: source_level,
                mip_level_count: 1,
                base_array_layer: 0,
                array_layer_count: 1,
            }) {
                Ok(view) => view,
                Err(error) => {
                    setup_error = Some(SceneRendererError::from(error));
                    break;
                }
            };
            sources.push(view);
            let set = match device.create_binding_set(self.prefilter_layout) {
                Ok(set) => set,
                Err(error) => {
                    setup_error = Some(SceneRendererError::from(error));
                    break;
                }
            };
            let writes = [
                BindingSetWrite::new(
                    self.texture_group,
                    self.texture_binding,
                    0,
                    BindingResource::TextureView(view),
                ),
                BindingSetWrite::new(
                    self.sampler_group,
                    self.sampler_binding,
                    0,
                    BindingResource::Sampler(self.sampler),
                ),
            ];
            match device.update_binding_set(set, &writes) {
                Ok(()) => prefilter_sets.push(set),
                Err(error) => {
                    let _ = device.destroy_binding_set(set);
                    setup_error = Some(SceneRendererError::from(error));
                    break;
                }
            }
        }
        if let Some(error) = setup_error {
            destroy_prefilter_resources(device, &mut prefilter_sets, &mut sources);
            let _ = device.destroy_command_list(list);
            let _ = device.destroy_command_pool(pool);
            return Err(error);
        }
        let recorded = (|| -> Result<(), SceneRendererError> {
            device.begin_command_list(list)?;
            // A re-capture finds every level already readable from the previous
            // pass; the first capture starts from an undefined layout.
            let initial_layout = if already_captured {
                TextureLayout::ShaderReadOnlyOptimal
            } else {
                TextureLayout::Undefined
            };
            // The placeholder stays bound until atmosphere LUTs are uploaded,
            // but validation checks its layout as soon as the descriptor is
            // statically referenced, so move it to read-only on first use.
            if let Some(texture) = self.placeholder_texture {
                let layout_before = if self.placeholder_ready {
                    TextureLayout::ShaderReadOnlyOptimal
                } else {
                    TextureLayout::Undefined
                };
                let transfer = device.begin_transfer_encoder(list)?;
                transfer.barrier(&[Barrier::Texture(TextureBarrier {
                    texture,
                    range: SubresourceRange::new(0, 1, 0, 1),
                    sync_before: if layout_before == TextureLayout::Undefined {
                        PipelineStage::NONE
                    } else {
                        PipelineStage::FRAGMENT_SHADER
                    },
                    sync_after: PipelineStage::FRAGMENT_SHADER,
                    access_before: if layout_before == TextureLayout::Undefined {
                        AccessFlags::NONE
                    } else {
                        AccessFlags::SHADER_SAMPLED_READ
                    },
                    access_after: AccessFlags::SHADER_SAMPLED_READ,
                    layout_before,
                    layout_after: TextureLayout::ShaderReadOnlyOptimal,
                    flags: BarrierFlags::NONE,
                })])?;
                transfer.end()?;
                self.placeholder_ready = true;
            }
            transition_all_mips(
                device,
                list,
                &self.desc,
                environment.texture,
                initial_layout,
            )?;
            for level in 0..self.desc.mip_levels {
                let (width, height) = self.desc.mip_extent(level);
                let (output_view, framebuffer) = create_environment_target(
                    device,
                    self.pipelines.render_pass,
                    environment.texture,
                    level,
                    width,
                    height,
                )?;
                targets.push((output_view, framebuffer));
                let prefilter_set = if level > 0 {
                    Some(prefilter_sets[(level - 1) as usize])
                } else {
                    None
                };
                self.record_environment_pass(
                    device,
                    list,
                    framebuffer,
                    width,
                    height,
                    level,
                    slot,
                    prefilter_set,
                )?;
                transition_to_shader_read(device, list, environment.texture, level)?;
            }
            device.end_command_list(list)?;
            Ok(())
        })();
        if let Err(error) = recorded {
            let _ = device.end_command_list(list);
            let _ = device.destroy_command_list(list);
            let _ = device.destroy_command_pool(pool);
            destroy_environment_targets(device, targets);
            destroy_prefilter_resources(device, &mut prefilter_sets, &mut sources);
            return Err(error);
        }
        let fence = match device.create_fence() {
            Ok(fence) => fence,
            Err(error) => {
                let _ = device.destroy_command_list(list);
                let _ = device.destroy_command_pool(pool);
                destroy_environment_targets(device, targets);
                destroy_prefilter_resources(device, &mut prefilter_sets, &mut sources);
                return Err(error.into());
            }
        };
        let submitted = device
            .submit(queue, &[list], Some(fence))
            .map_err(SceneRendererError::from)
            .and_then(|_| {
                device
                    .wait_fence(fence, 1)
                    .map_err(SceneRendererError::from)
            });
        let _ = device.destroy_fence(fence);
        // The list owns references to every framebuffer, view and descriptor set
        // it recorded, so those objects are released only after it is destroyed.
        let _ = device.destroy_command_list(list);
        let _ = device.destroy_command_pool(pool);
        destroy_environment_targets(device, targets);
        destroy_prefilter_resources(device, &mut prefilter_sets, &mut sources);
        submitted?;
        Ok(environment)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_environment_pass(
        &mut self,
        device: &Device,
        list: CommandListHandle,
        framebuffer: FramebufferHandle,
        width: u32,
        height: u32,
        level: u32,
        slot: usize,
        prefilter_set: Option<BindingSetHandle>,
    ) -> Result<(), SceneRendererError> {
        let begin = RenderPassBeginInfo {
            framebuffer,
            render_area: Rect2D {
                x: 0,
                y: 0,
                width,
                height,
            },
            clear_colors: vec![ClearColorValue::Float([0.0, 0.0, 0.0, 1.0])],
            clear_depth_stencil: None,
        };
        let encoder = device.begin_render_pass(list, begin)?;
        if level == 0 {
            encoder.set_graphics_pipeline(self.pipelines.capture)?;
            self.frame_view.bind_slot(&encoder, slot)?;
            self.params_slots[slot].bind(&encoder)?;
        } else {
            let roughness = if self.desc.mip_levels > 1 {
                level as f32 / (self.desc.mip_levels - 1) as f32
            } else {
                1.0
            };
            let prefilter_set = prefilter_set.ok_or_else(|| {
                SceneRendererError::Environment(
                    "sky prefilter pass is missing its descriptor set".to_string(),
                )
            })?;
            encoder.set_graphics_pipeline(self.pipelines.prefilter)?;
            encoder.bind_binding_set(self.texture_group, prefilter_set, &[])?;
            let mut push = Vec::with_capacity(SKY_PREFILTER_PUSH_BYTES as usize);
            push.extend_from_slice(&roughness.to_le_bytes());
            push.extend_from_slice(&[0u8; 12]);
            encoder.push_constants(self.push_stages, 0, &push)?;
        }
        encoder.set_viewport(Viewport {
            x: 0.0,
            y: 0.0,
            width: width as f32,
            height: height as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        })?;
        encoder.set_scissor(Rect2D {
            x: 0,
            y: 0,
            width,
            height,
        })?;
        encoder.draw(3, 1, 0, 0)?;
        encoder.end()?;
        Ok(())
    }

    fn create_environment_texture(
        &self,
        device: &Device,
    ) -> Result<SkyEnvironment, SceneRendererError> {
        let texture = device.create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: self.desc.width,
            height: self.desc.height,
            depth_or_layers: 1,
            mip_levels: self.desc.mip_levels,
            sample_count: 1,
            format: TextureFormat::Rgba16Float,
            // COPY_SRC keeps the captured levels readable for diagnostics and
            // automated verification without re-rendering the sky.
            usage: TextureUsage::SAMPLED | TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })?;
        Ok(SkyEnvironment {
            texture,
            width: self.desc.width,
            height: self.desc.height,
            mip_levels: self.desc.mip_levels,
        })
    }

    pub fn destroy(mut self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        let mut record = |result: Result<(), RhiError>| {
            if let Err(error) = result
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        };
        record(device.destroy_sampler(self.sampler));
        for slot in self.params_slots.drain(..) {
            record(slot.destroy(device));
        }
        record(self.frame_view.destroy(device));
        if let Some(environment) = self.environment.take() {
            record(device.destroy_texture(environment.texture));
        }
        record(self.atmosphere_cache.destroy(device));
        if let Some(sampler) = self.placeholder_sampler.take() {
            record(device.destroy_sampler(sampler));
        }
        if let Some(view) = self.placeholder_view.take() {
            record(device.destroy_texture_view(view));
        }
        if let Some(texture) = self.placeholder_texture.take() {
            record(device.destroy_texture(texture));
        }
        // Graphics pipelines and framebuffers keep the render pass alive, so it
        // is destroyed only after the pipeline cache released both.
        record(self.cache.destroy(device));
        record(device.destroy_render_pass(self.pipelines.render_pass));
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl std::fmt::Debug for SkyEnvironmentCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkyEnvironmentCapture")
            .field("width", &self.desc.width)
            .field("height", &self.desc.height)
            .field("mip_levels", &self.desc.mip_levels)
            .field("captured", &self.environment.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct CapturePlaceholder {
    texture: Option<TextureHandle>,
    view: Option<TextureViewHandle>,
    sampler: Option<SamplerHandle>,
}

impl CapturePlaceholder {
    fn destroy(&mut self, device: &Device) {
        if let Some(sampler) = self.sampler.take() {
            let _ = device.destroy_sampler(sampler);
        }
        if let Some(view) = self.view.take() {
            let _ = device.destroy_texture_view(view);
        }
        if let Some(texture) = self.texture.take() {
            let _ = device.destroy_texture(texture);
        }
    }
}

fn destroy_partial(
    device: &Device,
    frame_view: FrameViewResources,
    params_slots: Vec<GpuMaterial>,
    placeholder: &mut CapturePlaceholder,
    render_pass: RenderPassHandle,
) {
    for slot in params_slots {
        let _ = slot.destroy(device);
    }
    placeholder.destroy(device);
    let _ = frame_view.destroy(device);
    let _ = device.destroy_render_pass(render_pass);
}

fn destroy_environment_targets(
    device: &Device,
    targets: Vec<(TextureViewHandle, FramebufferHandle)>,
) {
    // Framebuffers hold their attachment views, so they are destroyed first.
    for (view, framebuffer) in targets {
        let _ = device.destroy_framebuffer(framebuffer);
        let _ = device.destroy_texture_view(view);
    }
}

fn destroy_prefilter_resources(
    device: &Device,
    sets: &mut Vec<BindingSetHandle>,
    views: &mut Vec<TextureViewHandle>,
) {
    for set in sets.drain(..) {
        let _ = device.destroy_binding_set(set);
    }
    for view in views.drain(..) {
        let _ = device.destroy_texture_view(view);
    }
}

fn create_environment_pipeline(
    cache: &mut RenderPipelineCache,
    device: &Device,
    layout: PipelineLayoutHandle,
    vertex: ShaderModuleHandle,
    fragment: ShaderModuleHandle,
    render_pass: RenderPassHandle,
) -> Result<GraphicsPipelineHandle, RhiError> {
    let mut desc = GraphicsPipelineDesc::new(layout, vertex, render_pass);
    desc.fragment_shader = Some(fragment);
    desc.color_targets = vec![ColorTargetState::new(TextureFormat::Rgba16Float)];
    desc.rasterization.cull_mode = CullMode::None;
    desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
    cache.graphics_pipeline(device, desc)
}

fn create_environment_target(
    device: &Device,
    render_pass: RenderPassHandle,
    texture: TextureHandle,
    level: u32,
    width: u32,
    height: u32,
) -> Result<(TextureViewHandle, FramebufferHandle), RhiError> {
    let view = device.create_texture_view(TextureViewDesc {
        texture,
        view_type: TextureViewType::D2,
        format: None,
        aspect: TextureAspect::Color,
        base_mip_level: level,
        mip_level_count: 1,
        base_array_layer: 0,
        array_layer_count: 1,
    })?;
    let framebuffer = match device.create_framebuffer(FramebufferDesc {
        render_pass,
        width,
        height,
        layers: 1,
        color_attachments: vec![FramebufferAttachment {
            view,
            resolve_view: None,
        }],
        depth_stencil: None,
        input_attachments: Vec::new(),
    }) {
        Ok(framebuffer) => framebuffer,
        Err(error) => {
            let _ = device.destroy_texture_view(view);
            return Err(error);
        }
    };
    Ok((view, framebuffer))
}

fn transition_all_mips(
    device: &Device,
    list: CommandListHandle,
    desc: &SkyEnvironmentDesc,
    texture: TextureHandle,
    layout_before: TextureLayout,
) -> Result<(), SceneRendererError> {
    let transfer = device.begin_transfer_encoder(list)?;
    let mut barriers = Vec::with_capacity(desc.mip_levels as usize);
    for level in 0..desc.mip_levels {
        barriers.push(Barrier::Texture(TextureBarrier {
            texture,
            range: SubresourceRange::new(level, 1, 0, 1),
            sync_before: if layout_before == TextureLayout::Undefined {
                PipelineStage::NONE
            } else {
                PipelineStage::FRAGMENT_SHADER
            },
            sync_after: PipelineStage::RENDER_TARGET,
            access_before: if layout_before == TextureLayout::Undefined {
                AccessFlags::NONE
            } else {
                AccessFlags::SHADER_SAMPLED_READ
            },
            access_after: AccessFlags::COLOR_ATTACHMENT_WRITE,
            layout_before,
            layout_after: TextureLayout::ColorAttachmentOptimal,
            flags: BarrierFlags::DISCARD,
        }));
    }
    transfer.barrier(&barriers)?;
    transfer.end()?;
    Ok(())
}

fn transition_to_shader_read(
    device: &Device,
    list: CommandListHandle,
    texture: TextureHandle,
    level: u32,
) -> Result<(), SceneRendererError> {
    let transfer = device.begin_transfer_encoder(list)?;
    transfer.barrier(&[Barrier::Texture(TextureBarrier {
        texture,
        range: SubresourceRange::new(level, 1, 0, 1),
        sync_before: PipelineStage::RENDER_TARGET,
        sync_after: PipelineStage::FRAGMENT_SHADER,
        access_before: AccessFlags::COLOR_ATTACHMENT_WRITE,
        access_after: AccessFlags::SHADER_SAMPLED_READ,
        layout_before: TextureLayout::ColorAttachmentOptimal,
        layout_after: TextureLayout::ShaderReadOnlyOptimal,
        flags: BarrierFlags::NONE,
    })])?;
    transfer.end()?;
    Ok(())
}

fn resolve_pass_texture(
    layout: &ShaderLayoutArtifact,
    name: &str,
) -> Result<SceneTextureBinding, SceneRendererError> {
    let binding = layout
        .bindings
        .iter()
        .find(|binding| binding.name == name)
        .ok_or_else(|| {
            SceneRendererError::Environment(format!(
                "sky prefilter shader is missing texture binding '{name}'"
            ))
        })?;
    if binding.kind != BindingKindArtifact::SampledTexture
        || binding.group != 2
        || binding.count != 1
        || binding.dynamic_offset
    {
        return Err(SceneRendererError::Environment(format!(
            "sky prefilter texture binding '{name}' must be a single Group 2 sampled texture without dynamic offsets"
        )));
    }
    Ok(SceneTextureBinding {
        group: binding.group,
        binding: binding.binding,
    })
}

fn resolve_pass_sampler(
    layout: &ShaderLayoutArtifact,
    name: &str,
) -> Result<SceneSamplerBinding, SceneRendererError> {
    let binding = layout
        .bindings
        .iter()
        .find(|binding| binding.name == name)
        .ok_or_else(|| {
            SceneRendererError::Environment(format!(
                "sky prefilter shader is missing sampler binding '{name}'"
            ))
        })?;
    if binding.kind != BindingKindArtifact::Sampler
        || binding.group != 2
        || binding.count != 1
        || binding.dynamic_offset
    {
        return Err(SceneRendererError::Environment(format!(
            "sky prefilter sampler binding '{name}' must be a single Group 2 sampler without dynamic offsets"
        )));
    }
    Ok(SceneSamplerBinding {
        group: binding.group,
        binding: binding.binding,
    })
}
