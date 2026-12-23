//! Forward scene draw recorder and GPU mesh/texture caches.
//!
//! Consumes a [`RenderFramePacket`] produced by RenderExtract, uploads
//! [`RawMesh`] payloads into vertex/index buffers, and records indexed draws
//! for the default forward pass. Scene-wide data is encoded into the shader's
//! reflected Group 1 frame-view block at reflected field offsets, while pass
//! storage buffers and material resources are bound through reflection-derived
//! semantic bindings resolved by [`SceneBindingLayout`].

use std::collections::BTreeMap;

use resonate_rhi::{
    AccessFlags, BindingLayoutHandle, BindingResource, BindingSetHandle, BindingSetWrite,
    BufferDesc, BufferHandle, BufferState, BufferUsage, ColorTargetState, CompareOp,
    ComputePipelineDesc, ComputePipelineHandle, CullMode, DepthStencilState, Device, DynamicState,
    GraphicsPipelineDesc, GraphicsPipelineHandle, IndexFormat, MemoryKind, PipelineLayoutHandle,
    PipelineStage, QueueHandle, Rect2D, RenderPassEncoder, RenderPassHandle, RhiError, SamplerDesc,
    SamplerHandle, ShaderModuleHandle, ShaderStageFlags, TextureHandle, TextureViewHandle,
    VertexAttribute, VertexBufferLayout, VertexFormat, VertexStepMode, Viewport,
};
use thiserror::Error;

use crate::execution::{ComputeRecordContext, PassRecorder, RenderPassRecordContext};
use crate::extract::{MESH_INSTANCE_CAST_SHADOW, RenderFramePacket};
use crate::graph::{PassId, ViewportExtent};
use crate::material::{
    GpuMaterial, MaterialError, MaterialGpuError, MaterialInstance, MaterialShaderPair,
    PackedMaterialParameters, create_material_graphics_pipeline_with_depth_compare,
    validate_material_contract,
};
use crate::mesh::{RawMesh, RawVertex};
use crate::pipeline_cache::RenderPipelineCache;
use crate::shader::{
    BindingKindArtifact, CookedShader, ParameterBlockArtifact, ShaderArtifactError,
    ShaderLayoutArtifact, ShaderStageKind,
};
use crate::texture::GpuTextureCache;

use super::lighting::{
    ClusterGrid, FORWARD_CLUSTER_BUILD_PUSH_BYTES, FORWARD_INDIRECT_COMMAND_BYTES,
    FORWARD_MAX_SCENE_INSTANCES, FORWARD_SHADOW_ATLAS_WIDTH, FORWARD_SHADOW_MAP_SIZE,
    FORWARD_SHADOW_PUSH_BYTES, FORWARD_VISIBILITY_CULL_PUSH_BYTES, ScenePassResources,
    build_shadow_cascades, encode_cluster_build_push, encode_shadow_push,
    encode_visibility_cull_push,
};
use super::scene_bindings::{
    ClusterBuildBindings, FrameViewLayout, SCENE_FRAME_VIEW_BLOCK, SceneBindingError,
    SceneBindingLayout, SceneBindingNames, VisibilityCullBindings, resolve_scene_material_binding,
};

/// Byte size of the forward scene push constant block: one scene-instance
/// index into the Group 2 instance storage buffer.
pub const FORWARD_SCENE_PUSH_BYTES: u32 = 4;
/// Number of frame-view uniform slots cycled across recorded frames.
pub const FORWARD_SCENE_FRAME_VIEW_SLOTS: usize = 3;
/// Reflected fragment binding names used by the present blit shader.
pub const PRESENT_BLIT_TEXTURE_BINDING: &str = "presentSource";
pub const PRESENT_BLIT_SAMPLER_BINDING: &str = "presentSampler";
const PRESENT_BLIT_SLOTS: usize = FORWARD_SCENE_FRAME_VIEW_SLOTS;
/// Reflected fragment binding names used by the tonemap shader.
pub const TONEMAP_TEXTURE_BINDING: &str = "tonemapSource";
pub const TONEMAP_SAMPLER_BINDING: &str = "tonemapSampler";
/// Byte size of the tonemap push constant block: exposure plus reserved space.
pub const TONEMAP_PUSH_BYTES: u32 = 16;
/// Reflected fragment binding names used by the FXAA shader.
pub const FXAA_TEXTURE_BINDING: &str = "fxaaSource";
pub const FXAA_SAMPLER_BINDING: &str = "fxaaSampler";
/// Byte size of the FXAA push constant block: source texel size plus reserved
/// space.
pub const FXAA_PUSH_BYTES: u32 = 16;
/// Reflected material-block name used by the procedural sky shader.
pub const SKY_PARAMS_BLOCK: &str = "skyParams";
const TONEMAP_SLOTS: usize = FORWARD_SCENE_FRAME_VIEW_SLOTS;
const FXAA_SLOTS: usize = FORWARD_SCENE_FRAME_VIEW_SLOTS;
const SKY_SLOTS: usize = FORWARD_SCENE_FRAME_VIEW_SLOTS;

/// Tunable parameters of the procedural sky pass.
///
/// The defaults reproduce the analytic environment fallback in `forward.slang`
/// (three ambient bands plus the two solar glow lobes) so enabling the sky pass
/// does not change the surrounding light colour. Colour multipliers scale the
/// neutral ambient colour instead of replacing it, which keeps the sky and the
/// material environment term continuous.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkyParameters {
    /// Angular radius of the solar disk in radians.
    pub sun_angular_radius: f32,
    /// Brightness of the solar disk relative to the directional light color.
    pub sun_disk_intensity: f32,
    /// Brightness of the tight solar glow lobe.
    pub glow_intensity: f32,
    /// Exponent of the tight solar glow lobe.
    pub glow_exponent: f32,
    /// Brightness of the wide solar glow lobe.
    pub wide_glow_intensity: f32,
    /// Exponent of the wide solar glow lobe.
    pub wide_glow_exponent: f32,
    /// Optional deterministic star field brightness; zero disables it.
    pub star_intensity: f32,
    /// Global scale applied to the final sky radiance.
    pub intensity: f32,
    /// Zenith band multiplier on the ambient colour.
    pub zenith_multiplier: [f32; 3],
    /// Horizon band multiplier on the ambient colour.
    pub horizon_multiplier: [f32; 3],
    /// Ground band multiplier on the ambient colour.
    pub ground_multiplier: [f32; 3],
}

impl Default for SkyParameters {
    fn default() -> Self {
        Self {
            sun_angular_radius: 0.0087266,
            sun_disk_intensity: 0.5,
            glow_intensity: 0.35,
            glow_exponent: 128.0,
            wide_glow_intensity: 0.02,
            wide_glow_exponent: 8.0,
            star_intensity: 0.0,
            intensity: 1.0,
            zenith_multiplier: [1.35, 1.35, 1.35],
            horizon_multiplier: [0.85, 0.85, 0.85],
            ground_multiplier: [0.32, 0.32, 0.32],
        }
    }
}

/// Errors from constructing or updating the forward scene renderer.
#[derive(Debug, Error)]
pub enum SceneRendererError {
    #[error(transparent)]
    Material(#[from] MaterialError),
    #[error(transparent)]
    MaterialGpu(#[from] MaterialGpuError),
    #[error(transparent)]
    Bindings(#[from] SceneBindingError),
    #[error(transparent)]
    Shader(#[from] ShaderArtifactError),
    #[error(transparent)]
    Rhi(#[from] RhiError),
    #[error("scene renderer error: {0}")]
    Scene(String),
    #[error("cluster build compute shader error: {0}")]
    ClusterBuild(String),
    #[error("visibility cull compute shader error: {0}")]
    VisibilityCull(String),
    #[error("directional shadow error: {0}")]
    DirectionalShadow(String),
    #[error("present blit error: {0}")]
    PresentBlit(String),
    #[error("tonemap error: {0}")]
    Tonemap(String),
    #[error("fxaa error: {0}")]
    Fxaa(String),
    #[error("sky error: {0}")]
    Sky(String),
    #[error("sky environment error: {0}")]
    Environment(String),
}

/// Uploaded GPU vertex and index buffers for one mesh asset.
#[derive(Debug, Clone, Copy)]
pub struct GpuMesh {
    pub vertex_buffer: BufferHandle,
    pub index_buffer: BufferHandle,
    pub vertex_count: u32,
    pub index_count: u32,
}

impl GpuMesh {
    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        if let Err(error) = device.destroy_buffer(self.index_buffer)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Err(error) = device.destroy_buffer(self.vertex_buffer)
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

pub(super) struct FrameViewResources {
    slots: [GpuMaterial; FORWARD_SCENE_FRAME_VIEW_SLOTS],
    layout: FrameViewLayout,
    cursor: usize,
    /// `[ibl enabled, max prefiltered mip, 0, 0]` written when the shader
    /// declares the optional captured-environment field.
    environment: [f32; 4],
}

impl FrameViewResources {
    pub(super) fn create(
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
        })
    }

    /// Select the captured-environment path for every following frame-view
    /// encode. `max_lod` is the widest prefiltered mip the surface shader may
    /// sample for its diffuse and rough specular lookups.
    pub(super) fn set_environment(&mut self, enabled: bool, max_lod: f32) {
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

    pub(super) fn prepare_next(
        &mut self,
        device: &Device,
        view: &crate::extract::RenderView,
        grid: ClusterGrid,
        viewport: ViewportExtent,
        tint: [f32; 4],
        exposure: f32,
    ) -> Result<usize, RhiError> {
        let slot = self.cursor;
        self.cursor = (self.cursor + 1) % self.slots.len();
        let packed = PackedMaterialParameters {
            data: self
                .layout
                .encode(view, grid, viewport, tint, exposure, self.environment),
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

    pub(super) fn bind_slot(
        &self,
        encoder: &RenderPassEncoder<'_>,
        slot: usize,
    ) -> Result<(), RhiError> {
        self.slots[slot].bind(encoder)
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

#[derive(Debug, Clone, Copy)]
struct PreparedFrame {
    frame_view_slot: usize,
    pass_buffers_slot: usize,
    indirect_draws: bool,
}

#[derive(Debug, Clone, Copy)]
struct PreparedComputeFrame {
    frame_number: u64,
    slot: usize,
    viewport: ViewportExtent,
    point_light_count: u32,
    instance_count: u32,
}

struct SceneMaterial {
    gpu_material: GpuMaterial,
}

#[derive(Debug, Clone, Copy)]
struct ClusterComputePipeline {
    pipeline: ComputePipelineHandle,
}

#[derive(Debug, Clone, Copy)]
struct VisibilityCullPipeline {
    pipeline: ComputePipelineHandle,
}

struct ShadowShaderState {
    module: ShaderModuleHandle,
    pipeline_layout: PipelineLayoutHandle,
    push_stages: ShaderStageFlags,
}

#[derive(Debug)]
struct BlitBindingSlot {
    set: BindingSetHandle,
    bound_view: Option<TextureViewHandle>,
}

/// Fullscreen sampled-pass shader state: one sampled source texture, one
/// sampler and a reflection-resolved push-constant block.
struct FullscreenShaderState {
    vertex_module: ShaderModuleHandle,
    fragment_module: ShaderModuleHandle,
    pipeline_layout: PipelineLayoutHandle,
    texture_group: u32,
    texture_binding: u32,
    sampler_group: u32,
    sampler_binding: u32,
    sampler: SamplerHandle,
    push_stages: ShaderStageFlags,
    push_bytes: u32,
    slots: Vec<BlitBindingSlot>,
}

impl FullscreenShaderState {
    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        destroy_blit_slots(device, &self.slots, Some(self.sampler))
    }
}

/// Reflection contract for a fullscreen sampled pass.
struct FullscreenPassSpec {
    label: &'static str,
    texture_binding: &'static str,
    sampler_binding: &'static str,
    /// Minimum push-constant bytes the shader must declare; `None` rejects any
    /// push constants.
    push_bytes: Option<u32>,
    error: fn(String) -> SceneRendererError,
}

fn destroy_blit_slots(
    device: &Device,
    slots: &[BlitBindingSlot],
    sampler: Option<SamplerHandle>,
) -> Result<(), RhiError> {
    let mut first_error = None;
    for slot in slots {
        if let Err(error) = device.destroy_binding_set(slot.set)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    if let Some(sampler) = sampler
        && let Err(error) = device.destroy_sampler(sampler)
        && first_error.is_none()
    {
        first_error = Some(error);
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Point every rotated binding set of a fullscreen pass at `texture` and drop
/// the previously sampled view. `None` leaves the current binding untouched.
fn set_fullscreen_source(
    device: &Device,
    shader: &mut Option<FullscreenShaderState>,
    bound_texture: &mut Option<TextureHandle>,
    bound_view: &mut Option<TextureViewHandle>,
    texture: Option<TextureHandle>,
    label: &str,
    error: fn(String) -> SceneRendererError,
) -> Result<(), SceneRendererError> {
    let Some(texture) = texture else {
        return Ok(());
    };
    if *bound_texture == Some(texture) && bound_view.is_some() {
        return Ok(());
    }
    let texture_desc = device.texture_desc(texture)?;
    if texture_desc.dimension != resonate_rhi::TextureDimension::D2 {
        return Err(error(format!("{label} source must be a 2D texture")));
    }
    if texture_desc.format.is_depth_stencil() {
        return Err(error(format!("{label} source must be a color texture")));
    }
    let new_view = device.create_texture_view(resonate_rhi::TextureViewDesc {
        texture,
        view_type: resonate_rhi::TextureViewType::D2,
        format: None,
        aspect: resonate_rhi::TextureAspect::Color,
        base_mip_level: 0,
        mip_level_count: 1,
        base_array_layer: 0,
        array_layer_count: 1,
    })?;
    let Some(state) = shader.as_mut() else {
        let _ = device.destroy_texture_view(new_view);
        return Err(error(format!("{label} source requires a {label} shader")));
    };
    let writes = [
        BindingSetWrite::new(
            state.texture_group,
            state.texture_binding,
            0,
            BindingResource::TextureView(new_view),
        ),
        BindingSetWrite::new(
            state.sampler_group,
            state.sampler_binding,
            0,
            BindingResource::Sampler(state.sampler),
        ),
    ];
    for slot in &mut state.slots {
        if let Err(cause) = device.update_binding_set(slot.set, &writes) {
            let _ = device.destroy_texture_view(new_view);
            return Err(cause.into());
        }
        slot.bound_view = Some(new_view);
    }
    let old_view = bound_view.replace(new_view);
    *bound_texture = Some(texture);
    if let Some(old_view) = old_view {
        device.destroy_texture_view(old_view)?;
    }
    Ok(())
}

/// Fullscreen procedural-sky shader state: a frame-view block plus a sky
/// parameter block, each rotated across recorded frames like the scene pass.
struct SkyShaderState {
    vertex_module: ShaderModuleHandle,
    fragment_module: ShaderModuleHandle,
    pipeline_layout: PipelineLayoutHandle,
    frame_view: FrameViewResources,
    params_block: ParameterBlockArtifact,
    params_slots: Vec<GpuMaterial>,
}

impl SkyShaderState {
    #[allow(clippy::too_many_arguments)]
    fn prepare(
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
            .prepare_next(device, view, grid, viewport, tint, exposure)?;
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

    fn bind(&self, encoder: &RenderPassEncoder<'_>, slot: usize) -> Result<(), RhiError> {
        self.frame_view.bind_slot(encoder, slot)?;
        self.params_slots[slot].bind(encoder)
    }

    fn destroy(self, device: &Device) -> Result<(), RhiError> {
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

/// Persistent draw state for the default forward pass.
pub struct ForwardSceneRenderer {
    pipeline_cache: RenderPipelineCache,
    shaders: MaterialShaderPair,
    material: MaterialInstance,
    material_block: ParameterBlockArtifact,
    binding_layout: BindingLayoutHandle,
    binding_names: SceneBindingNames,
    scene_bindings: SceneBindingLayout,
    gpu_material: GpuMaterial,
    materials: BTreeMap<u64, SceneMaterial>,
    frame_view: FrameViewResources,
    pass_buffers: ScenePassResources,
    textures: GpuTextureCache,
    forward_pass: PassId,
    depth_prepass_pass: Option<PassId>,
    cluster_compute: Option<ClusterComputePipeline>,
    cluster_build_pass: Option<PassId>,
    visibility_cull: Option<VisibilityCullPipeline>,
    visibility_cull_pass: Option<PassId>,
    shadow_shader: Option<ShadowShaderState>,
    shadow_pass: Option<PassId>,
    present_blit_shader: Option<FullscreenShaderState>,
    present_blit_pass: Option<PassId>,
    present_blit_texture: Option<TextureHandle>,
    present_blit_view: Option<TextureViewHandle>,
    present_blit_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    tonemap_shader: Option<FullscreenShaderState>,
    tonemap_pass: Option<PassId>,
    tonemap_texture: Option<TextureHandle>,
    tonemap_view: Option<TextureViewHandle>,
    tonemap_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    tonemap_exposure: f32,
    fxaa_shader: Option<FullscreenShaderState>,
    fxaa_pass: Option<PassId>,
    fxaa_texture: Option<TextureHandle>,
    fxaa_view: Option<TextureViewHandle>,
    fxaa_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    sky_shader: Option<SkyShaderState>,
    sky_pass: Option<PassId>,
    sky_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    sky_parameters: SkyParameters,
    scene_viewport: Option<ViewportExtent>,
    scene_exposure: f32,
    push_stages: ShaderStageFlags,
    pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    depth_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    shadow_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    prepared_frame: Option<PreparedFrame>,
    prepared_pass_slot: Option<(usize, ViewportExtent)>,
    prepared_compute: Option<PreparedComputeFrame>,
    frame_slot: Option<usize>,
    cull_dispatched: bool,
    scratch_index_counts: Vec<u32>,
    meshes: BTreeMap<u64, GpuMesh>,
    packet: Option<RenderFramePacket>,
    tint: [f32; 4],
}

impl std::fmt::Debug for ForwardSceneRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForwardSceneRenderer")
            .field("forward_pass", &self.forward_pass)
            .field("mesh_count", &self.meshes.len())
            .field("texture_count", &self.textures.len())
            .field("has_packet", &self.packet.is_some())
            .finish_non_exhaustive()
    }
}

impl ForwardSceneRenderer {
    /// Build the renderer with the default scene shader binding names.
    pub fn new(
        device: &Device,
        queue: QueueHandle,
        shaders: MaterialShaderPair,
        material: MaterialInstance,
        textures: GpuTextureCache,
        pipeline_cache_data: Vec<u8>,
        forward_pass: PassId,
    ) -> Result<Self, SceneRendererError> {
        Self::new_with_binding_names(
            device,
            queue,
            shaders,
            material,
            textures,
            pipeline_cache_data,
            forward_pass,
            SceneBindingNames::default(),
        )
    }

    /// Build the renderer with custom semantic binding names.
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_binding_names(
        device: &Device,
        queue: QueueHandle,
        shaders: MaterialShaderPair,
        material: MaterialInstance,
        mut textures: GpuTextureCache,
        pipeline_cache_data: Vec<u8>,
        forward_pass: PassId,
        binding_names: SceneBindingNames,
    ) -> Result<Self, SceneRendererError> {
        let mut pipeline_cache =
            RenderPipelineCache::with_pipeline_cache(device, pipeline_cache_data)?;
        macro_rules! cleanup_on_error {
            ($expr:expr) => {
                match $expr {
                    Ok(value) => value,
                    Err(error) => {
                        let _ = textures.destroy(device);
                        let _ = pipeline_cache.destroy(device);
                        return Err(error.into());
                    }
                }
            };
        }
        let block = cleanup_on_error!(validate_material_contract(
            material.definition(),
            &shaders.layout
        ));
        let material_block = block.clone();
        let scene_bindings =
            cleanup_on_error!(SceneBindingLayout::resolve(&shaders.layout, binding_names));
        let push_stages = shaders
            .layout
            .push_constant_stages(0, FORWARD_SCENE_PUSH_BYTES);
        if push_stages.is_empty() {
            let _ = textures.destroy(device);
            let _ = pipeline_cache.destroy(device);
            return Err(SceneRendererError::Scene(format!(
                "scene shader layout has no push constant range covering the {FORWARD_SCENE_PUSH_BYTES}-byte instance index"
            )));
        }
        let packed = cleanup_on_error!(material.pack(block));
        let binding_layout = cleanup_on_error!(
            pipeline_cache.binding_layout(device, shaders.layout.to_rhi_binding_layout())
        );
        let gpu_material = cleanup_on_error!(GpuMaterial::create(
            device,
            binding_layout,
            &shaders.layout,
            block,
            &packed,
            |binding| resolve_scene_material_binding(binding, device, &mut textures),
        ));
        let frame_view = match FrameViewResources::create(
            device,
            binding_layout,
            &shaders.layout,
            &scene_bindings.frame_view,
            scene_bindings.frame_view_layout.clone(),
        ) {
            Ok(frame_view) => frame_view,
            Err(error) => {
                let _ = gpu_material.destroy(device);
                let _ = textures.destroy(device);
                let _ = pipeline_cache.destroy(device);
                return Err(error);
            }
        };
        let pass_buffers =
            match ScenePassResources::create(device, queue, binding_layout, &scene_bindings) {
                Ok(pass_buffers) => pass_buffers,
                Err(error) => {
                    let _ = gpu_material.destroy(device);
                    let _ = frame_view.destroy(device);
                    let _ = textures.destroy(device);
                    let _ = pipeline_cache.destroy(device);
                    return Err(error);
                }
            };
        Ok(Self {
            pipeline_cache,
            shaders,
            material,
            material_block,
            binding_layout,
            binding_names,
            scene_bindings,
            gpu_material,
            materials: BTreeMap::new(),
            frame_view,
            pass_buffers,
            textures,
            forward_pass,
            depth_prepass_pass: None,
            cluster_compute: None,
            cluster_build_pass: None,
            visibility_cull: None,
            visibility_cull_pass: None,
            shadow_shader: None,
            shadow_pass: None,
            present_blit_shader: None,
            present_blit_pass: None,
            present_blit_texture: None,
            present_blit_view: None,
            present_blit_pipeline: None,
            tonemap_shader: None,
            tonemap_pass: None,
            tonemap_texture: None,
            tonemap_view: None,
            tonemap_pipeline: None,
            tonemap_exposure: 1.0,
            fxaa_shader: None,
            fxaa_pass: None,
            fxaa_texture: None,
            fxaa_view: None,
            fxaa_pipeline: None,
            sky_shader: None,
            sky_pass: None,
            sky_pipeline: None,
            sky_parameters: SkyParameters::default(),
            scene_viewport: None,
            scene_exposure: 1.0,
            push_stages,
            pipeline: None,
            depth_pipeline: None,
            shadow_pipeline: None,
            prepared_frame: None,
            prepared_pass_slot: None,
            prepared_compute: None,
            frame_slot: None,
            cull_dispatched: false,
            scratch_index_counts: Vec::with_capacity(FORWARD_MAX_SCENE_INSTANCES),
            meshes: BTreeMap::new(),
            packet: None,
            tint: [0.0; 4],
        })
    }

    /// Register a material variant that shares the renderer's shader pair and
    /// fixed-function render state. Items whose `material_asset_id` matches
    /// `asset_id` bind this material instead of the primary material.
    pub fn set_material(
        &mut self,
        device: &Device,
        asset_id: u64,
        material: MaterialInstance,
    ) -> Result<(), SceneRendererError> {
        let block = validate_material_contract(material.definition(), &self.shaders.layout)?;
        if material.definition().render_state != self.material.definition().render_state {
            return Err(SceneRendererError::Scene(format!(
                "material '{asset_id}' render state differs from the primary material; pipeline variants for different render states are not supported yet"
            )));
        }
        let packed = material.pack(block)?;
        let gpu_material = {
            let shaders = &self.shaders;
            let block = &self.material_block;
            let binding_layout = self.binding_layout;
            let textures = &mut self.textures;
            GpuMaterial::create(
                device,
                binding_layout,
                &shaders.layout,
                block,
                &packed,
                |binding| resolve_scene_material_binding(binding, device, textures),
            )?
        };
        if let Some(previous) = self
            .materials
            .insert(asset_id, SceneMaterial { gpu_material })
        {
            previous.gpu_material.destroy(device)?;
        }
        Ok(())
    }

    /// Remove a registered material variant and destroy its GPU resources.
    pub fn remove_material(&mut self, device: &Device, asset_id: u64) -> Result<bool, RhiError> {
        if let Some(material) = self.materials.remove(&asset_id) {
            material.gpu_material.destroy(device)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Number of materials available to this renderer (primary + variants).
    pub fn material_count(&self) -> usize {
        1 + self.materials.len()
    }

    /// Install the compute shader used by the optional cluster-build pass.
    pub fn set_cluster_compute_shader(
        &mut self,
        device: &Device,
        shader: CookedShader,
    ) -> Result<(), SceneRendererError> {
        if shader.stage != ShaderStageKind::Compute {
            return Err(SceneRendererError::ClusterBuild(format!(
                "expected a compute shader, found {:?}",
                shader.stage
            )));
        }
        shader.validate()?;
        ClusterBuildBindings::resolve(&shader.layout, &self.scene_bindings, self.binding_names)?;
        let push_stages = shader
            .layout
            .push_constant_stages(0, FORWARD_CLUSTER_BUILD_PUSH_BYTES);
        if !push_stages.contains(ShaderStageFlags::COMPUTE) {
            return Err(SceneRendererError::ClusterBuild(format!(
                "cluster build shader push constants must cover {} bytes for the compute stage",
                FORWARD_CLUSTER_BUILD_PUSH_BYTES
            )));
        }
        let compute_binding_layout = self
            .pipeline_cache
            .binding_layout(device, shader.layout.to_rhi_binding_layout())?;
        let compute_pipeline_layout = self.pipeline_cache.pipeline_layout(
            device,
            shader.layout.to_rhi_pipeline_layout(compute_binding_layout),
        )?;
        let module = self
            .pipeline_cache
            .shader_module(device, shader.to_rhi_shader_module_desc()?)?;
        let pipeline = self.pipeline_cache.compute_pipeline(
            device,
            ComputePipelineDesc::new(compute_pipeline_layout, module),
        )?;
        self.pass_buffers.ensure_compute_binding_sets(
            device,
            compute_binding_layout,
            &self.scene_bindings,
        )?;
        self.cluster_compute = Some(ClusterComputePipeline { pipeline });
        Ok(())
    }

    /// Configure the optional compute pass that builds cluster light lists.
    pub fn set_cluster_build_pass(&mut self, pass: Option<PassId>) {
        self.cluster_build_pass = pass;
    }

    /// Install the compute shader used by the optional visibility-cull pass.
    pub fn set_visibility_cull_shader(
        &mut self,
        device: &Device,
        shader: CookedShader,
    ) -> Result<(), SceneRendererError> {
        if shader.stage != ShaderStageKind::Compute {
            return Err(SceneRendererError::VisibilityCull(format!(
                "expected a compute shader, found {:?}",
                shader.stage
            )));
        }
        shader.validate()?;
        let bindings = VisibilityCullBindings::resolve(
            &shader.layout,
            &self.scene_bindings,
            self.binding_names,
        )?;
        let push_stages = shader
            .layout
            .push_constant_stages(0, FORWARD_VISIBILITY_CULL_PUSH_BYTES);
        if !push_stages.contains(ShaderStageFlags::COMPUTE) {
            return Err(SceneRendererError::VisibilityCull(format!(
                "visibility cull shader push constants must cover {} bytes for the compute stage",
                FORWARD_VISIBILITY_CULL_PUSH_BYTES
            )));
        }
        let compute_binding_layout = self
            .pipeline_cache
            .binding_layout(device, shader.layout.to_rhi_binding_layout())?;
        let compute_pipeline_layout = self.pipeline_cache.pipeline_layout(
            device,
            shader.layout.to_rhi_pipeline_layout(compute_binding_layout),
        )?;
        let module = self
            .pipeline_cache
            .shader_module(device, shader.to_rhi_shader_module_desc()?)?;
        let pipeline = self.pipeline_cache.compute_pipeline(
            device,
            ComputePipelineDesc::new(compute_pipeline_layout, module),
        )?;
        self.pass_buffers
            .ensure_cull_binding_sets(device, compute_binding_layout, &bindings)?;
        self.visibility_cull = Some(VisibilityCullPipeline { pipeline });
        Ok(())
    }

    /// Configure the optional compute pass that culls scene instances and
    /// writes indirect draw arguments.
    pub fn set_visibility_cull_pass(&mut self, pass: Option<PassId>) {
        self.visibility_cull_pass = pass;
    }

    /// Install the vertex shader used by the optional directional shadow map
    /// depth pass. It consumes the scene-instance storage buffer.
    pub fn set_shadow_shader(
        &mut self,
        device: &Device,
        shader: CookedShader,
    ) -> Result<(), SceneRendererError> {
        if shader.stage != ShaderStageKind::Vertex {
            return Err(SceneRendererError::DirectionalShadow(format!(
                "expected a vertex shader, found {:?}",
                shader.stage
            )));
        }
        shader.validate()?;
        if shader.layout.bindings.len() != 1 {
            return Err(SceneRendererError::DirectionalShadow(format!(
                "shadow shader must bind exactly one scene storage buffer, found {}",
                shader.layout.bindings.len()
            )));
        }
        let binding = &shader.layout.bindings[0];
        let scene_binding = self.scene_bindings.scene_instances;
        if binding.name != self.binding_names.scene_instances
            || binding.kind != crate::shader::BindingKindArtifact::StorageBuffer
            || binding.group != scene_binding.group
            || binding.binding != scene_binding.binding
            || binding.count != 1
            || binding.dynamic_offset
        {
            return Err(SceneRendererError::DirectionalShadow(format!(
                "shadow shader binding '{}' must match the graphics sceneInstances slot ({}, {})",
                binding.name, scene_binding.group, scene_binding.binding
            )));
        }
        let push_stages = shader
            .layout
            .push_constant_stages(0, FORWARD_SHADOW_PUSH_BYTES);
        if !push_stages.contains(ShaderStageFlags::VERTEX) {
            return Err(SceneRendererError::DirectionalShadow(format!(
                "shadow shader push constants must cover {} bytes for the vertex stage",
                FORWARD_SHADOW_PUSH_BYTES
            )));
        }
        let shadow_binding_layout = self
            .pipeline_cache
            .binding_layout(device, shader.layout.to_rhi_binding_layout())?;
        let pipeline_layout = self.pipeline_cache.pipeline_layout(
            device,
            shader.layout.to_rhi_pipeline_layout(shadow_binding_layout),
        )?;
        let module = self
            .pipeline_cache
            .shader_module(device, shader.to_rhi_shader_module_desc()?)?;
        self.pass_buffers.ensure_shadow_binding_sets(
            device,
            shadow_binding_layout,
            scene_binding,
        )?;
        self.shadow_shader = Some(ShadowShaderState {
            module,
            pipeline_layout,
            push_stages,
        });
        self.shadow_pipeline = None;
        Ok(())
    }

    /// Configure the optional directional shadow depth pass.
    pub fn set_shadow_pass(&mut self, pass: Option<PassId>) {
        self.shadow_pass = pass;
    }

    /// Configure the fullscreen present blit shader. The shader must declare
    /// exactly one sampled texture (`presentSource`) and one sampler
    /// (`presentSampler`) at reflected pass-scope bindings.
    pub fn set_present_blit_shader(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
    ) -> Result<(), SceneRendererError> {
        let spec = FullscreenPassSpec {
            label: "present blit",
            texture_binding: PRESENT_BLIT_TEXTURE_BINDING,
            sampler_binding: PRESENT_BLIT_SAMPLER_BINDING,
            push_bytes: None,
            error: SceneRendererError::PresentBlit,
        };
        let state = self.create_fullscreen_shader_state(
            device,
            vertex,
            fragment,
            &spec,
            PRESENT_BLIT_SLOTS,
        )?;
        if let Some(previous) = self.present_blit_shader.replace(state) {
            previous.destroy(device)?;
        }
        self.present_blit_pipeline = None;
        Ok(())
    }

    /// Configure the optional present blit pass.
    pub fn set_present_blit_pass(&mut self, pass: Option<PassId>) {
        self.present_blit_pass = pass;
    }

    /// Set the caller-owned scene-color texture sampled by the present blit.
    /// The renderer creates and owns the sampled view; the texture must stay
    /// alive until the renderer replaces or releases it.
    pub fn set_present_blit_target(
        &mut self,
        device: &Device,
        texture: Option<TextureHandle>,
    ) -> Result<(), SceneRendererError> {
        set_fullscreen_source(
            device,
            &mut self.present_blit_shader,
            &mut self.present_blit_texture,
            &mut self.present_blit_view,
            texture,
            "present blit",
            SceneRendererError::PresentBlit,
        )
    }

    /// Configure the fullscreen exposure/tonemap shader. The shader must
    /// declare exactly one sampled HDR texture (`tonemapSource`), one sampler
    /// (`tonemapSampler`) and a push-constant block covering
    /// [`TONEMAP_PUSH_BYTES`] bytes for the exposure parameter.
    pub fn set_tonemap_shader(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
    ) -> Result<(), SceneRendererError> {
        let spec = FullscreenPassSpec {
            label: "tonemap",
            texture_binding: TONEMAP_TEXTURE_BINDING,
            sampler_binding: TONEMAP_SAMPLER_BINDING,
            push_bytes: Some(TONEMAP_PUSH_BYTES),
            error: SceneRendererError::Tonemap,
        };
        let state =
            self.create_fullscreen_shader_state(device, vertex, fragment, &spec, TONEMAP_SLOTS)?;
        if let Some(previous) = self.tonemap_shader.replace(state) {
            previous.destroy(device)?;
        }
        self.tonemap_pipeline = None;
        Ok(())
    }

    /// Configure the fullscreen LDR antialiasing shader. The shader must
    /// declare exactly one sampled texture (`fxaaSource`), one sampler
    /// (`fxaaSampler`) and a push-constant block covering [`FXAA_PUSH_BYTES`]
    /// bytes for the source texel size.
    pub fn set_fxaa_shader(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
    ) -> Result<(), SceneRendererError> {
        let spec = FullscreenPassSpec {
            label: "fxaa",
            texture_binding: FXAA_TEXTURE_BINDING,
            sampler_binding: FXAA_SAMPLER_BINDING,
            push_bytes: Some(FXAA_PUSH_BYTES),
            error: SceneRendererError::Fxaa,
        };
        let state =
            self.create_fullscreen_shader_state(device, vertex, fragment, &spec, FXAA_SLOTS)?;
        if let Some(previous) = self.fxaa_shader.replace(state) {
            previous.destroy(device)?;
        }
        self.fxaa_pipeline = None;
        Ok(())
    }

    fn create_fullscreen_shader_state(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
        spec: &FullscreenPassSpec,
        slot_count: usize,
    ) -> Result<FullscreenShaderState, SceneRendererError> {
        let error = spec.error;
        let label = spec.label;
        if vertex.stage != ShaderStageKind::Vertex || fragment.stage != ShaderStageKind::Fragment {
            return Err(error(format!(
                "{label} shader pair must contain vertex and fragment stages"
            )));
        }
        let merged = ShaderLayoutArtifact::merge(&[&vertex.layout, &fragment.layout])?;
        let (push_stages, push_bytes) = match spec.push_bytes {
            None => {
                if !merged.push_constants.is_empty() {
                    return Err(error(format!(
                        "{label} shader must not declare push constants"
                    )));
                }
                (ShaderStageFlags::NONE, 0)
            }
            Some(required) => {
                let stages = merged.push_constant_stages(0, required);
                if stages.is_empty() {
                    return Err(error(format!(
                        "{label} shader push constants must cover {required} bytes"
                    )));
                }
                let bytes = merged
                    .push_constants
                    .iter()
                    .filter(|range| range.offset == 0)
                    .map(|range| range.size)
                    .max()
                    .unwrap_or(required)
                    .max(required);
                (stages, bytes)
            }
        };
        if merged.bindings.len() != 2 {
            return Err(error(format!(
                "{label} shader must declare exactly two bindings, found {}",
                merged.bindings.len()
            )));
        }
        let texture = merged
            .bindings
            .iter()
            .find(|binding| binding.name == spec.texture_binding)
            .ok_or_else(|| {
                error(format!(
                    "{label} shader is missing texture binding '{}'",
                    spec.texture_binding
                ))
            })?;
        let sampler = merged
            .bindings
            .iter()
            .find(|binding| binding.name == spec.sampler_binding)
            .ok_or_else(|| {
                error(format!(
                    "{label} shader is missing sampler binding '{}'",
                    spec.sampler_binding
                ))
            })?;
        if texture.kind != BindingKindArtifact::SampledTexture
            || texture.count != 1
            || texture.dynamic_offset
        {
            return Err(error(format!(
                "{label} texture binding '{}' must be a single sampled texture",
                texture.name
            )));
        }
        if sampler.kind != BindingKindArtifact::Sampler
            || sampler.count != 1
            || sampler.dynamic_offset
        {
            return Err(error(format!(
                "{label} sampler binding '{}' must be a single sampler",
                sampler.name
            )));
        }
        let binding_layout = self
            .pipeline_cache
            .binding_layout(device, merged.to_rhi_binding_layout())?;
        let pipeline_layout = self
            .pipeline_cache
            .pipeline_layout(device, merged.to_rhi_pipeline_layout(binding_layout))?;
        let vertex_module = self
            .pipeline_cache
            .shader_module(device, vertex.to_rhi_shader_module_desc()?)?;
        let fragment_module = self
            .pipeline_cache
            .shader_module(device, fragment.to_rhi_shader_module_desc()?)?;
        // The source is sampled with a clamped linear sampler so the fullscreen
        // triangle maps it without bleeding at the target edges.
        let sampler_handle = device.create_sampler(SamplerDesc {
            mag_filter: resonate_rhi::FilterMode::Linear,
            min_filter: resonate_rhi::FilterMode::Linear,
            mipmap_filter: resonate_rhi::FilterMode::Nearest,
            address_u: resonate_rhi::AddressMode::ClampToEdge,
            address_v: resonate_rhi::AddressMode::ClampToEdge,
            address_w: resonate_rhi::AddressMode::ClampToEdge,
            ..SamplerDesc::default()
        })?;
        let mut slots = Vec::with_capacity(slot_count);
        for _ in 0..slot_count {
            match device.create_binding_set(binding_layout) {
                Ok(set) => slots.push(BlitBindingSlot {
                    set,
                    bound_view: None,
                }),
                Err(error) => {
                    for slot in slots {
                        let _ = device.destroy_binding_set(slot.set);
                    }
                    let _ = device.destroy_sampler(sampler_handle);
                    return Err(error.into());
                }
            }
        }
        Ok(FullscreenShaderState {
            vertex_module,
            fragment_module,
            pipeline_layout,
            texture_group: texture.group,
            texture_binding: texture.binding,
            sampler_group: sampler.group,
            sampler_binding: sampler.binding,
            sampler: sampler_handle,
            push_stages,
            push_bytes,
            slots,
        })
    }

    /// Configure the optional exposure/tonemap pass.
    pub fn set_tonemap_pass(&mut self, pass: Option<PassId>) {
        self.tonemap_pass = pass;
    }

    /// Configure the optional LDR antialiasing pass.
    pub fn set_fxaa_pass(&mut self, pass: Option<PassId>) {
        self.fxaa_pass = pass;
    }

    /// Configure the fullscreen procedural-sky shader. The shader must declare
    /// the shared `frameView` block and a `skyParams` material block; the
    /// renderer resolves both by reflection.
    pub fn set_sky_shader(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
    ) -> Result<(), SceneRendererError> {
        let error = SceneRendererError::Sky;
        if vertex.stage != ShaderStageKind::Vertex || fragment.stage != ShaderStageKind::Fragment {
            return Err(error(
                "sky shader pair must contain vertex and fragment stages".to_string(),
            ));
        }
        let merged = ShaderLayoutArtifact::merge(&[&vertex.layout, &fragment.layout])?;
        let frame_view_block = merged
            .parameter_blocks
            .iter()
            .find(|block| block.name == SCENE_FRAME_VIEW_BLOCK)
            .cloned()
            .ok_or_else(|| {
                error(format!(
                    "sky shader is missing the '{SCENE_FRAME_VIEW_BLOCK}' frame-view block"
                ))
            })?;
        let frame_view_layout = FrameViewLayout::from_block(&frame_view_block)?;
        let params_block = merged
            .parameter_blocks
            .iter()
            .find(|block| block.name == SKY_PARAMS_BLOCK)
            .cloned()
            .ok_or_else(|| {
                error(format!(
                    "sky shader is missing the '{SKY_PARAMS_BLOCK}' parameter block"
                ))
            })?;
        if merged
            .parameter_block_uniform_binding(&params_block)
            .is_none()
        {
            return Err(error(format!(
                "sky parameter block '{SKY_PARAMS_BLOCK}' has no reflected uniform binding"
            )));
        }
        validate_sky_parameter_block(&params_block)?;
        let binding_layout = self
            .pipeline_cache
            .binding_layout(device, merged.to_rhi_binding_layout())?;
        let pipeline_layout = self
            .pipeline_cache
            .pipeline_layout(device, merged.to_rhi_pipeline_layout(binding_layout))?;
        let vertex_module = self
            .pipeline_cache
            .shader_module(device, vertex.to_rhi_shader_module_desc()?)?;
        let fragment_module = self
            .pipeline_cache
            .shader_module(device, fragment.to_rhi_shader_module_desc()?)?;
        let frame_view = FrameViewResources::create(
            device,
            binding_layout,
            &merged,
            &frame_view_block,
            frame_view_layout,
        )?;
        let empty = PackedMaterialParameters {
            data: vec![0u8; params_block.size_bytes as usize],
            resources: Vec::new(),
        };
        let mut params_slots = Vec::with_capacity(SKY_SLOTS);
        for _ in 0..SKY_SLOTS {
            match GpuMaterial::create(
                device,
                binding_layout,
                &merged,
                &params_block,
                &empty,
                |binding| {
                    Err(MaterialError::Gpu {
                        code: "sky.parameter-resource".to_string(),
                        message: format!(
                            "sky parameter block '{SKY_PARAMS_BLOCK}' must not declare resource field '{}'",
                            binding.name
                        ),
                    })
                },
            ) {
                Ok(slot) => params_slots.push(slot),
                Err(cause) => {
                    for slot in params_slots {
                        let _ = slot.destroy(device);
                    }
                    let _ = frame_view.destroy(device);
                    return Err(SceneRendererError::MaterialGpu(cause));
                }
            }
        }
        let state = SkyShaderState {
            vertex_module,
            fragment_module,
            pipeline_layout,
            frame_view,
            params_block,
            params_slots,
        };
        if let Some(previous) = self.sky_shader.replace(state) {
            previous.destroy(device)?;
        }
        self.sky_pipeline = None;
        Ok(())
    }

    /// Configure the optional procedural-sky pass.
    pub fn set_sky_pass(&mut self, pass: Option<PassId>) {
        self.sky_pass = pass;
    }

    /// Override the procedural-sky tunables. Ignored until a sky shader is set.
    pub fn set_sky_parameters(&mut self, parameters: SkyParameters) {
        self.sky_parameters = parameters;
    }

    /// Current procedural-sky tunables.
    pub fn sky_parameters(&self) -> SkyParameters {
        self.sky_parameters
    }

    /// Bind the captured environment texture sampled by the IBL forward
    /// variant. The texture is caller-owned and must outlive the renderer.
    ///
    /// Call this before the first submitted frame: replacing the descriptor
    /// while recorded work still references the pass binding sets is rejected
    /// by the RHI under validation. Without an IBL shader the call is a no-op,
    /// because no environment descriptor exists.
    pub fn set_sky_environment(
        &mut self,
        device: &Device,
        texture: TextureHandle,
    ) -> Result<(), SceneRendererError> {
        let desc = device.texture_desc(texture)?;
        self.pass_buffers.set_environment_texture(device, texture)?;
        self.frame_view
            .set_environment(true, desc.mip_levels.saturating_sub(1) as f32);
        Ok(())
    }

    /// Set the linear exposure multiplier applied before the tonemap curve.
    pub fn set_tonemap_exposure(&mut self, exposure: f32) {
        self.tonemap_exposure = if exposure.is_finite() {
            exposure.max(0.0)
        } else {
            1.0
        };
    }

    /// Current linear exposure multiplier applied to HDR scene color.
    pub fn tonemap_exposure(&self) -> f32 {
        self.tonemap_exposure
    }

    /// Set the linear exposure multiplier encoded into the frame-view block for
    /// the inline LDR forward variant. The HDR path ignores it because its
    /// tonemap pass carries the exposure in a push constant.
    pub fn set_scene_exposure(&mut self, exposure: f32) {
        self.scene_exposure = if exposure.is_finite() {
            exposure.max(0.0)
        } else {
            1.0
        };
    }

    /// Linear exposure multiplier encoded for the inline LDR forward variant.
    pub fn scene_exposure(&self) -> f32 {
        self.scene_exposure
    }

    /// Set the caller-owned HDR scene-color texture sampled by the tonemap
    /// pass. The renderer creates and owns the sampled view; the texture must
    /// stay alive until the renderer replaces or releases it.
    pub fn set_tonemap_source(
        &mut self,
        device: &Device,
        texture: Option<TextureHandle>,
    ) -> Result<(), SceneRendererError> {
        set_fullscreen_source(
            device,
            &mut self.tonemap_shader,
            &mut self.tonemap_texture,
            &mut self.tonemap_view,
            texture,
            "tonemap",
            SceneRendererError::Tonemap,
        )
    }

    /// Set the caller-owned LDR scene-color texture sampled by the FXAA pass.
    /// The renderer creates and owns the sampled view; the texture must stay
    /// alive until the renderer replaces or releases it.
    pub fn set_fxaa_source(
        &mut self,
        device: &Device,
        texture: Option<TextureHandle>,
    ) -> Result<(), SceneRendererError> {
        set_fullscreen_source(
            device,
            &mut self.fxaa_shader,
            &mut self.fxaa_texture,
            &mut self.fxaa_view,
            texture,
            "fxaa",
            SceneRendererError::Fxaa,
        )
    }

    /// Texture handle of the shadow atlas selected for the current frame.
    pub fn shadow_map_texture(&self) -> Option<TextureHandle> {
        self.pass_buffers
            .shadow_map_texture(self.frame_slot.unwrap_or(0))
    }

    /// Viewport extent used by the compute scene passes. Must match the
    /// render area of the consuming graphics passes.
    pub fn set_scene_viewport(&mut self, viewport: ViewportExtent) {
        self.scene_viewport = Some(viewport);
    }

    /// Configure the optional depth-prepass pass from [`crate::pipeline::ForwardPipeline`].
    pub fn set_depth_prepass_pass(&mut self, pass: Option<PassId>) {
        self.depth_prepass_pass = pass;
    }

    pub fn set_frame_packet(&mut self, packet: RenderFramePacket) {
        let slot = self.pass_buffers.allocate_frame_slot();
        self.frame_slot = Some(slot);
        self.packet = Some(packet);
        self.prepared_frame = None;
        self.prepared_pass_slot = None;
        self.prepared_compute = None;
        self.cull_dispatched = false;
    }

    pub fn set_tint(&mut self, tint: [f32; 4]) {
        self.tint = tint;
    }

    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }

    pub fn contains_mesh(&self, asset_id: u64) -> bool {
        self.meshes.contains_key(&asset_id)
    }

    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }

    pub fn sampler_count(&self) -> usize {
        self.textures.sampler_count()
    }

    pub fn texture_cache(&self) -> &GpuTextureCache {
        &self.textures
    }

    /// Upload (or replace) a raw mesh under a stable asset ID.
    pub fn upload_mesh(
        &mut self,
        device: &Device,
        asset_id: u64,
        mesh: &RawMesh,
    ) -> Result<(), SceneRendererError> {
        mesh.validate()
            .map_err(|error| SceneRendererError::Scene(error.to_string()))?;
        let vertex_count = u32::try_from(mesh.vertex_count())
            .map_err(|_| SceneRendererError::Scene("mesh has too many vertices".to_string()))?;
        let index_count = u32::try_from(mesh.index_count())
            .map_err(|_| SceneRendererError::Scene("mesh has too many indices".to_string()))?;
        let vertex_bytes = encode_vertices(mesh);
        let index_bytes = encode_indices(mesh);
        let vertex_buffer = device.create_buffer(BufferDesc {
            size: vertex_bytes.len() as u64,
            usage: BufferUsage::VERTEX,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })?;
        let index_buffer = match device.create_buffer(BufferDesc {
            size: index_bytes.len() as u64,
            usage: BufferUsage::INDEX,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        }) {
            Ok(buffer) => buffer,
            Err(error) => {
                let _ = device.destroy_buffer(vertex_buffer);
                return Err(error.into());
            }
        };
        let upload = (|| -> Result<(), RhiError> {
            {
                let mut mapping = device.map_buffer(vertex_buffer, 0, vertex_bytes.len() as u64)?;
                mapping.copy_from_slice(&vertex_bytes);
                mapping.flush()?;
            }
            {
                let mut mapping = device.map_buffer(index_buffer, 0, index_bytes.len() as u64)?;
                mapping.copy_from_slice(&index_bytes);
                mapping.flush()?;
            }
            Ok(())
        })();
        if let Err(error) = upload {
            let _ = device.destroy_buffer(index_buffer);
            let _ = device.destroy_buffer(vertex_buffer);
            return Err(error.into());
        }
        let gpu_mesh = GpuMesh {
            vertex_buffer,
            index_buffer,
            vertex_count,
            index_count,
        };
        if let Some(previous) = self.meshes.insert(asset_id, gpu_mesh) {
            previous.destroy(device)?;
        }
        Ok(())
    }

    pub fn remove_mesh(&mut self, device: &Device, asset_id: u64) -> Result<(), RhiError> {
        if let Some(mesh) = self.meshes.remove(&asset_id) {
            mesh.destroy(device)?;
        }
        Ok(())
    }

    pub fn pipeline_cache_data(&self, device: &Device) -> Result<Vec<u8>, RhiError> {
        self.pipeline_cache.pipeline_cache_data(device)
    }

    /// Drop every cached graphics pipeline and the shared pipeline cache after
    /// a render pass object changed. Pipelines are bound to concrete render
    /// passes, so all of them must be recreated together.
    fn invalidate_graphics_pipelines(&mut self, device: &Device) -> Result<(), RhiError> {
        self.pipeline = None;
        self.depth_pipeline = None;
        self.shadow_pipeline = None;
        self.present_blit_pipeline = None;
        self.tonemap_pipeline = None;
        self.fxaa_pipeline = None;
        self.sky_pipeline = None;
        self.pipeline_cache.clear_graphics_pipelines(device)
    }

    fn ensure_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let depth_compare_override = self
            .depth_prepass_pass
            .is_some()
            .then_some(CompareOp::GreaterOrEqual);
        let pipeline = create_material_graphics_pipeline_with_depth_compare(
            &mut self.pipeline_cache,
            device,
            &self.shaders,
            self.material.definition(),
            render_pass,
            vec![raw_vertex_layout()],
            vec![DynamicState::Viewport, DynamicState::Scissor],
            depth_compare_override,
        )
        .map_err(|error| RhiError::InvalidArgument(error.to_string()))?;
        self.pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn ensure_depth_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.depth_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.depth_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let layout = self.pipeline_cache.pipeline_layout(
            device,
            self.shaders
                .layout
                .to_rhi_pipeline_layout(self.binding_layout),
        )?;
        let vertex_shader = self.pipeline_cache.shader_module(
            device,
            self.shaders
                .vertex
                .to_rhi_shader_module_desc()
                .map_err(|error| RhiError::InvalidArgument(error.to_string()))?,
        )?;
        let mut desc = GraphicsPipelineDesc::new(layout, vertex_shader, render_pass);
        desc.vertex_buffers = vec![raw_vertex_layout()];
        desc.color_targets = Vec::new();
        desc.rasterization.cull_mode = self.material.definition().render_state.rhi_cull_mode();
        desc.depth_stencil = Some(DepthStencilState {
            depth_test: true,
            depth_write: true,
            depth_compare: CompareOp::Greater,
        });
        desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
        let pipeline = self.pipeline_cache.graphics_pipeline(device, desc)?;
        self.depth_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn ensure_shadow_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.shadow_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.shadow_shader.is_none() {
            return Err(RhiError::InvalidArgument(
                "shadow pass is configured without a shadow shader".into(),
            ));
        }
        if self.shadow_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let state = self
            .shadow_shader
            .as_ref()
            .expect("shadow shader checked above");
        let mut desc = GraphicsPipelineDesc::new(state.pipeline_layout, state.module, render_pass);
        desc.vertex_buffers = vec![shadow_vertex_layout()];
        desc.color_targets = Vec::new();
        desc.rasterization.cull_mode = CullMode::None;
        desc.depth_stencil = Some(DepthStencilState {
            depth_test: true,
            depth_write: true,
            depth_compare: CompareOp::Greater,
        });
        desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
        let pipeline = self.pipeline_cache.graphics_pipeline(device, desc)?;
        self.shadow_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn record_shadow(&mut self, context: &RenderPassRecordContext<'_>) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let Some(view) = packet.primary_view() else {
            return Ok(());
        };
        let push_stages = self
            .shadow_shader
            .as_ref()
            .ok_or_else(|| {
                RhiError::InvalidArgument(
                    "shadow pass is configured without a shadow shader".into(),
                )
            })?
            .push_stages;
        let pipeline = self
            .shadow_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| {
                RhiError::InvalidArgument("shadow pipeline is not initialized".into())
            })?;
        let viewport = self.scene_viewport.ok_or_else(|| {
            RhiError::InvalidArgument(
                "shadow pass requires set_scene_viewport before recording".to_string(),
            )
        })?;
        let grid = ClusterGrid::for_viewport(viewport);
        let prepared = if let Some(prepared) = self.prepared_frame {
            prepared
        } else {
            let indirect_draws = self.cull_dispatched;
            let frame_slot = self.frame_slot.ok_or_else(|| {
                RhiError::InvalidArgument("shadow pass requires a frame packet".to_string())
            })?;
            let prepared = prepare_frame_slots(
                &mut self.frame_view,
                &mut self.pass_buffers,
                &mut self.prepared_pass_slot,
                context.device,
                frame_slot,
                view,
                viewport,
                grid,
                self.tint,
                self.scene_exposure,
                indirect_draws,
                true,
            )?;
            self.prepared_frame = Some(prepared);
            self.prepared_compute = None;
            self.cull_dispatched = false;
            prepared
        };
        context.encoder.set_graphics_pipeline(pipeline)?;
        self.pass_buffers
            .bind_shadow_slot(context.encoder, prepared.pass_buffers_slot)?;
        let cascades = build_shadow_cascades(view);
        if !cascades.enabled {
            return Ok(());
        }
        let map_size = FORWARD_SHADOW_MAP_SIZE;
        debug_assert_eq!(area.width, FORWARD_SHADOW_ATLAS_WIDTH);
        for (cascade, matrix) in cascades.matrices.iter().enumerate() {
            let origin_x = cascade as u32 * map_size;
            context.encoder.set_viewport(Viewport {
                x: origin_x as f32,
                y: 0.0,
                width: map_size as f32,
                height: map_size as f32,
                min_depth: 0.0,
                max_depth: 1.0,
            })?;
            context.encoder.set_scissor(Rect2D {
                x: origin_x as i32,
                y: 0,
                width: map_size,
                height: map_size,
            })?;
            for (item_index, item) in view
                .items
                .iter()
                .enumerate()
                .take(FORWARD_MAX_SCENE_INSTANCES)
            {
                if item.flags & MESH_INSTANCE_CAST_SHADOW == 0 {
                    continue;
                }
                let Some(mesh) = self.meshes.get(&item.mesh_asset_id) else {
                    continue;
                };
                let push = encode_shadow_push(matrix, item_index as u32);
                context.encoder.push_constants(push_stages, 0, &push)?;
                context
                    .encoder
                    .set_vertex_buffer(0, mesh.vertex_buffer, 0)?;
                context
                    .encoder
                    .set_index_buffer(mesh.index_buffer, 0, IndexFormat::Uint32)?;
                context.encoder.draw_indexed(mesh.index_count, 1, 0, 0, 0)?;
            }
        }
        Ok(())
    }

    fn record_depth_prepass(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let Some(view) = packet.primary_view() else {
            return Ok(());
        };
        let pipeline = self
            .depth_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| {
                RhiError::InvalidArgument("depth prepass pipeline is not initialized".into())
            })?;
        context.encoder.set_graphics_pipeline(pipeline)?;
        let viewport = ViewportExtent {
            width: area.width,
            height: area.height,
        };
        let grid = ClusterGrid::for_viewport(viewport);
        let prepared = if let Some(prepared) = self.prepared_frame {
            prepared
        } else {
            let indirect_draws = self.cull_dispatched;
            let shadow_enabled = self.shadow_pass.is_some() && self.shadow_shader.is_some();
            let frame_slot = self.frame_slot.ok_or_else(|| {
                RhiError::InvalidArgument("scene pass requires a frame packet".to_string())
            })?;
            let prepared = prepare_frame_slots(
                &mut self.frame_view,
                &mut self.pass_buffers,
                &mut self.prepared_pass_slot,
                context.device,
                frame_slot,
                view,
                viewport,
                grid,
                self.tint,
                self.scene_exposure,
                indirect_draws,
                shadow_enabled,
            )?;
            self.prepared_frame = Some(prepared);
            self.prepared_compute = None;
            self.cull_dispatched = false;
            prepared
        };
        bind_frame_slots(
            &self.frame_view,
            &self.pass_buffers,
            context.encoder,
            prepared,
        )?;
        self.gpu_material.bind(context.encoder)?;
        set_scene_viewport(context.encoder, area)?;
        let indirect_buffer = prepared.indirect_draws.then(|| {
            self.pass_buffers
                .indirect_buffer(prepared.pass_buffers_slot)
        });
        let push_stages = self.push_stages;
        for (item_index, item) in view.items.iter().enumerate() {
            if item_index >= FORWARD_MAX_SCENE_INSTANCES {
                break;
            }
            let Some(mesh) = self.meshes.get(&item.mesh_asset_id) else {
                continue;
            };
            context.encoder.push_constants(
                push_stages,
                0,
                &encode_instance_index(item_index as u32),
            )?;
            context
                .encoder
                .set_vertex_buffer(0, mesh.vertex_buffer, 0)?;
            context
                .encoder
                .set_index_buffer(mesh.index_buffer, 0, IndexFormat::Uint32)?;
            if let Some(indirect_buffer) = indirect_buffer {
                context.encoder.draw_indexed_indirect(
                    indirect_buffer,
                    item_index as u64 * FORWARD_INDIRECT_COMMAND_BYTES as u64,
                )?;
            } else {
                context.encoder.draw_indexed(mesh.index_count, 1, 0, 0, 0)?;
            }
        }
        Ok(())
    }

    fn record_scene(&mut self, context: &RenderPassRecordContext<'_>) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let Some(view) = packet.primary_view() else {
            return Ok(());
        };
        let pipeline = self
            .pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| RhiError::InvalidArgument("scene pipeline is not initialized".into()))?;
        context.encoder.set_graphics_pipeline(pipeline)?;
        let viewport = ViewportExtent {
            width: area.width,
            height: area.height,
        };
        let grid = ClusterGrid::for_viewport(viewport);
        let prepared = if let Some(prepared) = self.prepared_frame {
            prepared
        } else {
            let indirect_draws = self.cull_dispatched;
            let shadow_enabled = self.shadow_pass.is_some() && self.shadow_shader.is_some();
            let frame_slot = self.frame_slot.ok_or_else(|| {
                RhiError::InvalidArgument("scene pass requires a frame packet".to_string())
            })?;
            let prepared = prepare_frame_slots(
                &mut self.frame_view,
                &mut self.pass_buffers,
                &mut self.prepared_pass_slot,
                context.device,
                frame_slot,
                view,
                viewport,
                grid,
                self.tint,
                self.scene_exposure,
                indirect_draws,
                shadow_enabled,
            )?;
            self.prepared_frame = Some(prepared);
            self.prepared_compute = None;
            self.cull_dispatched = false;
            prepared
        };
        bind_frame_slots(
            &self.frame_view,
            &self.pass_buffers,
            context.encoder,
            prepared,
        )?;
        self.gpu_material.bind(context.encoder)?;
        set_scene_viewport(context.encoder, area)?;
        let indirect_buffer = prepared.indirect_draws.then(|| {
            self.pass_buffers
                .indirect_buffer(prepared.pass_buffers_slot)
        });
        let push_stages = self.push_stages;
        let mut current_material: Option<u64> = None;
        for (item_index, item) in view.items.iter().enumerate() {
            if item_index >= FORWARD_MAX_SCENE_INSTANCES {
                break;
            }
            let Some(mesh) = self.meshes.get(&item.mesh_asset_id) else {
                continue;
            };
            let desired_material = self
                .materials
                .contains_key(&item.material_asset_id)
                .then_some(item.material_asset_id);
            if desired_material != current_material {
                match desired_material.and_then(|id| self.materials.get(&id)) {
                    Some(material) => material.gpu_material.bind(context.encoder)?,
                    None => self.gpu_material.bind(context.encoder)?,
                }
                current_material = desired_material;
            }
            let push_data = encode_instance_index(item_index as u32);
            context.encoder.push_constants(push_stages, 0, &push_data)?;
            context
                .encoder
                .set_vertex_buffer(0, mesh.vertex_buffer, 0)?;
            context
                .encoder
                .set_index_buffer(mesh.index_buffer, 0, IndexFormat::Uint32)?;
            if let Some(indirect_buffer) = indirect_buffer {
                context.encoder.draw_indexed_indirect(
                    indirect_buffer,
                    item_index as u64 * FORWARD_INDIRECT_COMMAND_BYTES as u64,
                )?;
            } else {
                context.encoder.draw_indexed(mesh.index_count, 1, 0, 0, 0)?;
            }
        }
        Ok(())
    }

    /// Release all GPU resources owned by the renderer.
    fn ensure_present_blit_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.present_blit_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.present_blit_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let state = self.present_blit_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument(
                "present blit pass is configured without a blit shader".to_string(),
            )
        })?;
        let render_pass_desc = device.render_pass_desc(render_pass)?;
        let mut desc =
            GraphicsPipelineDesc::new(state.pipeline_layout, state.vertex_module, render_pass);
        desc.fragment_shader = Some(state.fragment_module);
        desc.color_targets = render_pass_desc
            .color_attachments
            .iter()
            .map(|attachment| ColorTargetState::new(attachment.format))
            .collect();
        desc.rasterization.cull_mode = CullMode::None;
        desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
        let pipeline = self.pipeline_cache.graphics_pipeline(device, desc)?;
        self.present_blit_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn record_present_blit(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        if self.present_blit_view.is_none() {
            return Err(RhiError::InvalidArgument(
                "present blit pass requires set_present_blit_target".to_string(),
            ));
        }
        let pipeline = self
            .present_blit_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| {
                RhiError::InvalidArgument("present blit pipeline is not initialized".into())
            })?;
        let slot_index = self.frame_slot.unwrap_or(0) % PRESENT_BLIT_SLOTS;
        let state = self.present_blit_shader.as_mut().ok_or_else(|| {
            RhiError::InvalidArgument(
                "present blit pass is configured without a blit shader".to_string(),
            )
        })?;
        let texture_group = state.texture_group;
        let sampler_group = state.sampler_group;
        let set = state.slots[slot_index].set;
        context.encoder.set_graphics_pipeline(pipeline)?;
        context.encoder.bind_binding_set(texture_group, set, &[])?;
        if sampler_group != texture_group {
            context.encoder.bind_binding_set(sampler_group, set, &[])?;
        }
        set_scene_viewport(context.encoder, area)?;
        context.encoder.draw(3, 1, 0, 0)
    }

    fn ensure_tonemap_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.tonemap_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.tonemap_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let state = self.tonemap_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument(
                "tonemap pass is configured without a tonemap shader".to_string(),
            )
        })?;
        let render_pass_desc = device.render_pass_desc(render_pass)?;
        let mut desc =
            GraphicsPipelineDesc::new(state.pipeline_layout, state.vertex_module, render_pass);
        desc.fragment_shader = Some(state.fragment_module);
        desc.color_targets = render_pass_desc
            .color_attachments
            .iter()
            .map(|attachment| ColorTargetState::new(attachment.format))
            .collect();
        desc.rasterization.cull_mode = CullMode::None;
        desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
        let pipeline = self.pipeline_cache.graphics_pipeline(device, desc)?;
        self.tonemap_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn record_tonemap(&mut self, context: &RenderPassRecordContext<'_>) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        if self.tonemap_view.is_none() {
            return Err(RhiError::InvalidArgument(
                "tonemap pass requires set_tonemap_source".to_string(),
            ));
        }
        let pipeline = self
            .tonemap_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| {
                RhiError::InvalidArgument("tonemap pipeline is not initialized".into())
            })?;
        let slot_index = self.frame_slot.unwrap_or(0) % TONEMAP_SLOTS;
        let exposure = self.tonemap_exposure;
        let state = self.tonemap_shader.as_mut().ok_or_else(|| {
            RhiError::InvalidArgument(
                "tonemap pass is configured without a tonemap shader".to_string(),
            )
        })?;
        let texture_group = state.texture_group;
        let sampler_group = state.sampler_group;
        let push_stages = state.push_stages;
        let set = state.slots[slot_index].set;
        let mut push = vec![0u8; state.push_bytes as usize];
        push[..4].copy_from_slice(&exposure.to_le_bytes());
        context.encoder.set_graphics_pipeline(pipeline)?;
        context.encoder.bind_binding_set(texture_group, set, &[])?;
        if sampler_group != texture_group {
            context.encoder.bind_binding_set(sampler_group, set, &[])?;
        }
        context.encoder.push_constants(push_stages, 0, &push)?;
        set_scene_viewport(context.encoder, area)?;
        context.encoder.draw(3, 1, 0, 0)
    }

    fn ensure_fxaa_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.fxaa_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.fxaa_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let state = self.fxaa_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("fxaa pass is configured without an fxaa shader".to_string())
        })?;
        let render_pass_desc = device.render_pass_desc(render_pass)?;
        let mut desc =
            GraphicsPipelineDesc::new(state.pipeline_layout, state.vertex_module, render_pass);
        desc.fragment_shader = Some(state.fragment_module);
        desc.color_targets = render_pass_desc
            .color_attachments
            .iter()
            .map(|attachment| ColorTargetState::new(attachment.format))
            .collect();
        desc.rasterization.cull_mode = CullMode::None;
        desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
        let pipeline = self.pipeline_cache.graphics_pipeline(device, desc)?;
        self.fxaa_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn record_fxaa(&mut self, context: &RenderPassRecordContext<'_>) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        if self.fxaa_view.is_none() {
            return Err(RhiError::InvalidArgument(
                "fxaa pass requires set_fxaa_source".to_string(),
            ));
        }
        let pipeline = self
            .fxaa_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| RhiError::InvalidArgument("fxaa pipeline is not initialized".into()))?;
        let slot_index = self.frame_slot.unwrap_or(0) % FXAA_SLOTS;
        let state = self.fxaa_shader.as_mut().ok_or_else(|| {
            RhiError::InvalidArgument("fxaa pass is configured without an fxaa shader".to_string())
        })?;
        let texture_group = state.texture_group;
        let sampler_group = state.sampler_group;
        let push_stages = state.push_stages;
        let set = state.slots[slot_index].set;
        let mut push = vec![0u8; state.push_bytes as usize];
        // FXAA runs at render resolution, so the destination render area is
        // also the source texel grid.
        push[..4].copy_from_slice(&(1.0 / area.width.max(1) as f32).to_le_bytes());
        push[4..8].copy_from_slice(&(1.0 / area.height.max(1) as f32).to_le_bytes());
        context.encoder.set_graphics_pipeline(pipeline)?;
        context.encoder.bind_binding_set(texture_group, set, &[])?;
        if sampler_group != texture_group {
            context.encoder.bind_binding_set(sampler_group, set, &[])?;
        }
        context.encoder.push_constants(push_stages, 0, &push)?;
        set_scene_viewport(context.encoder, area)?;
        context.encoder.draw(3, 1, 0, 0)
    }

    fn ensure_sky_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.sky_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.sky_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let state = self.sky_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("sky pass is configured without a sky shader".to_string())
        })?;
        let render_pass_desc = device.render_pass_desc(render_pass)?;
        let mut desc =
            GraphicsPipelineDesc::new(state.pipeline_layout, state.vertex_module, render_pass);
        desc.fragment_shader = Some(state.fragment_module);
        desc.color_targets = render_pass_desc
            .color_attachments
            .iter()
            .map(|attachment| ColorTargetState::new(attachment.format))
            .collect();
        desc.rasterization.cull_mode = CullMode::None;
        desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
        let pipeline = self.pipeline_cache.graphics_pipeline(device, desc)?;
        self.sky_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn record_sky(&mut self, context: &RenderPassRecordContext<'_>) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let Some(view) = packet.primary_view() else {
            return Ok(());
        };
        let pipeline = self
            .sky_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| RhiError::InvalidArgument("sky pipeline is not initialized".into()))?;
        let viewport = ViewportExtent {
            width: area.width,
            height: area.height,
        };
        let grid = ClusterGrid::for_viewport(viewport);
        let params = self.sky_parameters;
        let state = self.sky_shader.as_mut().ok_or_else(|| {
            RhiError::InvalidArgument("sky pass is configured without a sky shader".to_string())
        })?;
        let slot = state.prepare(
            context.device,
            view,
            grid,
            viewport,
            self.tint,
            self.scene_exposure,
            &params,
        )?;
        context.encoder.set_graphics_pipeline(pipeline)?;
        state.bind(context.encoder, slot)?;
        set_scene_viewport(context.encoder, area)?;
        context.encoder.draw(3, 1, 0, 0)
    }

    pub fn destroy(mut self, device: &Device) -> Result<(), RhiError> {
        self.pipeline = None;
        self.depth_pipeline = None;
        self.shadow_pipeline = None;
        self.present_blit_pipeline = None;
        self.tonemap_pipeline = None;
        self.fxaa_pipeline = None;
        self.sky_pipeline = None;
        let mut first_error = None;
        for mesh in self.meshes.values() {
            record_error(&mut first_error, mesh.destroy(device));
        }
        self.meshes.clear();
        for material in self.materials.into_values() {
            record_error(&mut first_error, material.gpu_material.destroy(device));
        }
        record_error(&mut first_error, self.gpu_material.destroy(device));
        record_error(&mut first_error, self.frame_view.destroy(device));
        record_error(&mut first_error, self.pass_buffers.destroy(device));
        record_error(&mut first_error, self.textures.destroy(device));
        if let Some(blit) = self.present_blit_shader.take() {
            record_error(&mut first_error, blit.destroy(device));
        }
        if let Some(view) = self.present_blit_view.take() {
            record_error(&mut first_error, device.destroy_texture_view(view));
        }
        if let Some(tonemap) = self.tonemap_shader.take() {
            record_error(&mut first_error, tonemap.destroy(device));
        }
        if let Some(view) = self.tonemap_view.take() {
            record_error(&mut first_error, device.destroy_texture_view(view));
        }
        if let Some(fxaa) = self.fxaa_shader.take() {
            record_error(&mut first_error, fxaa.destroy(device));
        }
        if let Some(view) = self.fxaa_view.take() {
            record_error(&mut first_error, device.destroy_texture_view(view));
        }
        if let Some(sky) = self.sky_shader.take() {
            record_error(&mut first_error, sky.destroy(device));
        }
        record_error(&mut first_error, self.pipeline_cache.destroy(device));
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl PassRecorder for ForwardSceneRenderer {
    fn release_graphics_pipelines(&mut self, device: &Device) -> Result<(), RhiError> {
        self.invalidate_graphics_pipelines(device)
    }

    fn record_compute(&mut self, context: &ComputeRecordContext<'_>) -> Result<(), RhiError> {
        let is_cull = self.visibility_cull_pass == Some(context.pass);
        let is_cluster = self.cluster_build_pass == Some(context.pass);
        if !is_cull && !is_cluster {
            return Ok(());
        }
        if is_cull && self.visibility_cull.is_none() {
            return Err(RhiError::InvalidArgument(
                "visibility cull pass is configured without a compute shader".to_string(),
            ));
        }
        if is_cluster && self.cluster_compute.is_none() {
            return Err(RhiError::InvalidArgument(
                "cluster build pass is configured without a compute shader".to_string(),
            ));
        }
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let Some(view) = packet.primary_view() else {
            return Ok(());
        };
        let viewport = self.scene_viewport.ok_or_else(|| {
            RhiError::InvalidArgument(
                "compute scene pass requires set_scene_viewport before recording".to_string(),
            )
        })?;
        let grid = ClusterGrid::for_viewport(viewport);
        let prepared = if let Some(prepared) = self.prepared_compute
            && prepared.frame_number == packet.frame_number
            && prepared.viewport == viewport
        {
            prepared
        } else {
            self.prepared_frame = None;
            self.cull_dispatched = false;
            self.scratch_index_counts.clear();
            for item in view.items.iter().take(FORWARD_MAX_SCENE_INSTANCES) {
                let index_count = self
                    .meshes
                    .get(&item.mesh_asset_id)
                    .map_or(0, |mesh| mesh.index_count);
                self.scratch_index_counts.push(index_count);
            }
            let gpu_cluster_build =
                self.cluster_compute.is_some() && self.cluster_build_pass.is_some();
            let shadow_enabled = self.shadow_pass.is_some() && self.shadow_shader.is_some();
            let frame_slot = self.frame_slot.ok_or_else(|| {
                RhiError::InvalidArgument("compute scene pass requires a frame packet".to_string())
            })?;
            let slot = self.pass_buffers.prepare_compute_slot(
                context.device,
                frame_slot,
                view,
                viewport,
                grid,
                gpu_cluster_build,
                &self.scratch_index_counts,
                shadow_enabled,
            )?;
            let prepared = PreparedComputeFrame {
                frame_number: packet.frame_number,
                slot: slot.slot,
                viewport,
                point_light_count: slot.point_light_count,
                instance_count: slot.instance_count,
            };
            self.prepared_compute = Some(prepared);
            self.prepared_pass_slot = Some((prepared.slot, viewport));
            prepared
        };
        if is_cull {
            let pipeline = self
                .visibility_cull
                .as_ref()
                .map(|pipeline| pipeline.pipeline)
                .expect("visibility cull pipeline checked above");
            let push = encode_visibility_cull_push(&view.view_proj, prepared.instance_count);
            context.encoder.set_compute_pipeline(pipeline)?;
            self.pass_buffers
                .bind_cull_slot(context.encoder, prepared.slot)?;
            context
                .encoder
                .push_constants(ShaderStageFlags::COMPUTE, 0, &push)?;
            if prepared.instance_count > 0 {
                context
                    .encoder
                    .dispatch(prepared.instance_count.div_ceil(64), 1, 1)?;
            }
            self.pass_buffers
                .barrier_after_cull(context.encoder, prepared.slot)?;
            self.cull_dispatched = true;
        }
        if is_cluster {
            let pipeline = self
                .cluster_compute
                .as_ref()
                .map(|pipeline| pipeline.pipeline)
                .expect("cluster compute pipeline checked above");
            let push = encode_cluster_build_push(
                &view.view_proj,
                viewport,
                grid,
                prepared.point_light_count,
            );
            context.encoder.set_compute_pipeline(pipeline)?;
            self.pass_buffers
                .bind_compute_slot(context.encoder, prepared.slot)?;
            context
                .encoder
                .push_constants(ShaderStageFlags::COMPUTE, 0, &push)?;
            context
                .encoder
                .dispatch(grid.cluster_count() as u32, 1, 1)?;
            self.pass_buffers
                .barrier_after_compute(context.encoder, prepared.slot)?;
        }
        Ok(())
    }

    fn record_render_pass(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), RhiError> {
        if Some(context.pass) == self.shadow_pass {
            self.ensure_shadow_pipeline(context.device, context.render_pass)?;
            return self.record_shadow(context);
        }
        if Some(context.pass) == self.depth_prepass_pass {
            self.ensure_depth_pipeline(context.device, context.render_pass)?;
            return self.record_depth_prepass(context);
        }
        if Some(context.pass) == self.present_blit_pass {
            self.ensure_present_blit_pipeline(context.device, context.render_pass)?;
            return self.record_present_blit(context);
        }
        if Some(context.pass) == self.tonemap_pass {
            self.ensure_tonemap_pipeline(context.device, context.render_pass)?;
            return self.record_tonemap(context);
        }
        if Some(context.pass) == self.fxaa_pass {
            self.ensure_fxaa_pipeline(context.device, context.render_pass)?;
            return self.record_fxaa(context);
        }
        if Some(context.pass) == self.sky_pass {
            self.ensure_sky_pipeline(context.device, context.render_pass)?;
            return self.record_sky(context);
        }
        if context.pass != self.forward_pass {
            return Ok(());
        }
        self.ensure_pipeline(context.device, context.render_pass)?;
        self.record_scene(context)
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_frame_slots(
    frame_view: &mut FrameViewResources,
    pass_buffers: &mut ScenePassResources,
    prepared_pass_slot: &mut Option<(usize, ViewportExtent)>,
    device: &Device,
    slot_index: usize,
    view: &crate::extract::RenderView,
    viewport: ViewportExtent,
    grid: ClusterGrid,
    tint: [f32; 4],
    exposure: f32,
    indirect_draws: bool,
    shadow_enabled: bool,
) -> Result<PreparedFrame, RhiError> {
    let frame_view_slot = frame_view.prepare_next(device, view, grid, viewport, tint, exposure)?;
    let (pass_buffers_slot, used_prepared) = match prepared_pass_slot.take() {
        Some((slot, prepared_viewport)) if prepared_viewport == viewport => (slot, true),
        Some((_, prepared_viewport)) => {
            return Err(RhiError::InvalidArgument(format!(
                "compute scene pass viewport {}x{} does not match the render area {}x{}",
                prepared_viewport.width, prepared_viewport.height, viewport.width, viewport.height
            )));
        }
        None => (
            pass_buffers.prepare_next(device, slot_index, view, viewport, grid, shadow_enabled)?,
            false,
        ),
    };
    Ok(PreparedFrame {
        frame_view_slot,
        pass_buffers_slot,
        indirect_draws: indirect_draws && used_prepared,
    })
}

fn bind_frame_slots(
    frame_view: &FrameViewResources,
    pass_buffers: &ScenePassResources,
    encoder: &RenderPassEncoder<'_>,
    slots: PreparedFrame,
) -> Result<(), RhiError> {
    frame_view.bind_slot(encoder, slots.frame_view_slot)?;
    pass_buffers.bind_slot(encoder, slots.pass_buffers_slot)
}

fn shadow_vertex_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        stride: RawVertex::BYTES as u32,
        step_mode: VertexStepMode::Vertex,
        attributes: vec![VertexAttribute {
            location: 0,
            format: VertexFormat::Float32x3,
            offset: 0,
        }],
    }
}

fn raw_vertex_layout() -> VertexBufferLayout {
    VertexBufferLayout {
        stride: RawVertex::BYTES as u32,
        step_mode: VertexStepMode::Vertex,
        attributes: vec![
            VertexAttribute {
                location: 0,
                format: VertexFormat::Float32x3,
                offset: 0,
            },
            VertexAttribute {
                location: 1,
                format: VertexFormat::Float32x3,
                offset: 12,
            },
            VertexAttribute {
                location: 2,
                format: VertexFormat::Float32x2,
                offset: 24,
            },
        ],
    }
}

fn set_scene_viewport(encoder: &RenderPassEncoder<'_>, area: Rect2D) -> Result<(), RhiError> {
    encoder.set_viewport(Viewport {
        x: area.x as f32,
        y: area.y as f32,
        width: area.width as f32,
        height: area.height as f32,
        min_depth: 0.0,
        max_depth: 1.0,
    })?;
    encoder.set_scissor(area)
}

fn encode_vertices(mesh: &RawMesh) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(mesh.vertex_count() * RawVertex::BYTES);
    for vertex in &mesh.vertices {
        for value in vertex.position {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for value in vertex.normal {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for value in vertex.uv {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    bytes
}

fn encode_indices(mesh: &RawMesh) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(mesh.index_count() * 4);
    for index in &mesh.indices {
        bytes.extend_from_slice(&index.to_le_bytes());
    }
    bytes
}

fn encode_instance_index(index: u32) -> [u8; FORWARD_SCENE_PUSH_BYTES as usize] {
    index.to_le_bytes()
}

const SKY_PARAMETER_FIELDS: [&str; 9] = [
    "sunDisk",
    "sunGlow",
    "zenith",
    "horizon",
    "ground",
    "viewProjInv0",
    "viewProjInv1",
    "viewProjInv2",
    "viewProjInv3",
];

pub(super) fn validate_sky_parameter_block(
    block: &ParameterBlockArtifact,
) -> Result<(), SceneRendererError> {
    for name in SKY_PARAMETER_FIELDS {
        let field = block.field(name).ok_or_else(|| {
            SceneRendererError::Sky(format!(
                "sky parameter block '{SKY_PARAMS_BLOCK}' is missing field '{name}'"
            ))
        })?;
        if field.slang_type != "float4" {
            return Err(SceneRendererError::Sky(format!(
                "sky parameter field '{name}' must be float4, found '{}'",
                field.slang_type
            )));
        }
        if field.offset.is_none() {
            return Err(SceneRendererError::Sky(format!(
                "sky parameter field '{name}' has no reflected uniform offset"
            )));
        }
    }
    Ok(())
}

fn sky_field_offset(block: &ParameterBlockArtifact, name: &str) -> Result<u32, SceneRendererError> {
    block
        .field(name)
        .and_then(|field| field.offset)
        .ok_or_else(|| {
            SceneRendererError::Sky(format!(
                "sky parameter block '{SKY_PARAMS_BLOCK}' is missing field '{name}'"
            ))
        })
}

fn write_sky_vec4(bytes: &mut [u8], offset: u32, values: [f32; 4]) {
    let start = offset as usize;
    for (index, value) in values.into_iter().enumerate() {
        let offset = start + index * 4;
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
}

/// Encode the sky parameter block for one frame.
///
/// The inverse view-projection is recomputed every frame because the camera can
/// move, while the material tunables stay constant until the caller overrides
/// them.
pub(super) fn encode_sky_parameters(
    block: &ParameterBlockArtifact,
    params: &SkyParameters,
    view_proj: &resonate_math::Mat4,
) -> Result<Vec<u8>, SceneRendererError> {
    let mut bytes = vec![0u8; block.size_bytes as usize];
    let radius = if params.sun_angular_radius.is_finite() {
        params.sun_angular_radius.max(1.0e-4)
    } else {
        0.0087266
    };
    let softness = (radius * 0.5).max(1.0e-4);
    let inner = radius.cos();
    let outer = (radius + softness).cos();
    write_sky_vec4(
        &mut bytes,
        sky_field_offset(block, "sunDisk")?,
        [
            inner,
            outer,
            params.sun_disk_intensity,
            params.glow_intensity,
        ],
    );
    write_sky_vec4(
        &mut bytes,
        sky_field_offset(block, "sunGlow")?,
        [
            params.glow_exponent,
            params.wide_glow_exponent,
            params.wide_glow_intensity,
            params.star_intensity,
        ],
    );
    let [zr, zg, zb] = params.zenith_multiplier;
    write_sky_vec4(
        &mut bytes,
        sky_field_offset(block, "zenith")?,
        [zr, zg, zb, params.intensity],
    );
    let [hr, hg, hb] = params.horizon_multiplier;
    write_sky_vec4(
        &mut bytes,
        sky_field_offset(block, "horizon")?,
        [hr, hg, hb, 0.0],
    );
    let [gr, gg, gb] = params.ground_multiplier;
    write_sky_vec4(
        &mut bytes,
        sky_field_offset(block, "ground")?,
        [gr, gg, gb, 0.0],
    );
    let inverse = view_proj.inverse().unwrap_or(resonate_math::Mat4::IDENTITY);
    for (index, column) in inverse.cols.iter().enumerate() {
        let name = SKY_PARAMETER_FIELDS[5 + index];
        write_sky_vec4(
            &mut bytes,
            sky_field_offset(block, name)?,
            [column.x, column.y, column.z, column.w],
        );
    }
    Ok(bytes)
}

fn record_error(slot: &mut Option<RhiError>, result: Result<(), RhiError>) {
    if slot.is_none() {
        *slot = result.err();
    }
}
