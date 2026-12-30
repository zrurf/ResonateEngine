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
    AccessFlags, AddressMode, BindingLayoutHandle, BindingResource, BindingSetHandle,
    BindingSetWrite, BlendComponent, BlendFactor, BlendState, BufferDesc, BufferHandle,
    BufferState, BufferUsage, ColorTargetState, ColorWriteMask, CompareOp, ComputePipelineDesc,
    ComputePipelineHandle, CullMode, DepthStencilState, Device, DynamicState, FilterMode,
    GraphicsPipelineDesc, GraphicsPipelineHandle, IndexFormat, MemoryKind, PipelineLayoutHandle,
    PipelineStage, QueueHandle, Rect2D, RenderPassEncoder, RenderPassHandle, RhiError, SamplerDesc,
    SamplerHandle, ShaderModuleHandle, ShaderStageFlags, TextureAspect, TextureDesc,
    TextureDimension, TextureFormat, TextureHandle, TextureLayout, TextureState, TextureUsage,
    TextureViewDesc, TextureViewHandle, TextureViewType, VertexAttribute, VertexBufferLayout,
    VertexFormat, VertexStepMode, Viewport,
};
use thiserror::Error;

use crate::execution::{ComputeRecordContext, PassRecorder, RenderPassRecordContext};
use crate::extract::RenderFramePacket;
use crate::graph::{PassId, ResourceId, ViewportExtent};
use crate::material::{
    GpuMaterial, MaterialError, MaterialGpuError, MaterialInstance, MaterialResourceBinding,
    MaterialResourceValue, MaterialSampler, MaterialShaderPair, PackedMaterialParameters,
    create_material_graphics_pipeline_with_depth_compare, validate_material_contract,
};
use crate::mesh::{MeshSlab, MeshSlabError, RawMesh, RawVertex};
use crate::pipeline_cache::RenderPipelineCache;
use crate::shader::{
    BindingKindArtifact, CookedShader, ParameterBlockArtifact, ShaderArtifactError,
    ShaderLayoutArtifact, ShaderStageKind,
};
use crate::texture::{GpuTextureCache, PLACEHOLDER_WHITE_ASSET_ID, RawTexture};

use super::atmosphere::{ATMOSPHERE_SKY_VIEW_ASSET_ID, ATMOSPHERE_TRANSMITTANCE_ASSET_ID};
use super::batching::{MeshDrawInfo, SceneDrawPlan, build_scene_draw_plan};
use super::cloud::{
    CLOUD_DETAIL_NOISE_ASSET_ID, CLOUD_SCATTER_LUT_ASSET_ID, CLOUD_SCATTER_MAX_OPTICAL_DEPTH,
    CLOUD_SHAPE_NOISE_ASSET_ID, CLOUD_WEATHER_ASSET_ID, detail_noise_texture, scatter_lut_texture,
    shape_noise_texture, weather_texture,
};
use super::lighting::{
    ClusterGrid, CsmSettings, FORWARD_CLUSTER_BUILD_PUSH_BYTES, FORWARD_INDIRECT_COMMAND_BYTES,
    FORWARD_MAX_POINT_LIGHTS, FORWARD_POINT_SHADOW_DATA_BYTES, FORWARD_POINT_SHADOW_ENTRY_BYTES,
    FORWARD_SHADOW_PUSH_BYTES, FORWARD_VISIBILITY_CULL_PUSH_BYTES, RenderCapacityStats,
    ScenePassResources, encode_cluster_build_push, encode_shadow_push, encode_visibility_cull_push,
};
use super::scene_bindings::{
    ClusterBuildBindings, FrameViewLayout, SCENE_FRAME_VIEW_BLOCK, SceneBindingError,
    SceneBindingLayout, SceneBindingNames, VisibilityCullBindings, directional_light,
    resolve_scene_material_binding,
};

/// Byte size of the legacy forward scene push constant block. Instance
/// indexing moved to `SV_StartInstanceLocation`, so the constant is retained
/// only for API compatibility.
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
/// Reflected fragment binding names used by the SSAO generation shader.
pub const SSAO_DEPTH_TEXTURE_BINDING: &str = "ssaoDepth";
pub const SSAO_DEPTH_SAMPLER_BINDING: &str = "ssaoDepthSampler";
/// Reflected fragment binding names used by the SSAO blur shader. The depth
/// source reuses the generation names; the raw AO source is the second pair.
pub const SSAO_BLUR_SOURCE_TEXTURE_BINDING: &str = "ssaoSource";
pub const SSAO_BLUR_SOURCE_SAMPLER_BINDING: &str = "ssaoSourceSampler";
/// Reflected material-block name used by the procedural sky shader.
pub const SKY_PARAMS_BLOCK: &str = "skyParams";
/// Reflected material-block name used by the volumetric cloud shader.
pub const CLOUD_PARAMS_BLOCK: &str = "cloudParams";

/// GPU views of the atmosphere LUTs bound into sky-family shaders.
#[derive(Debug, Clone, Copy)]
pub struct SkyAtmosphereBinding {
    pub transmittance_view: TextureViewHandle,
    pub sky_view_view: TextureViewHandle,
    pub linear_sampler: SamplerHandle,
}

/// Static resources resolved for the reflected sky parameter block.
pub(super) struct SkyStaticResources {
    pub(super) transmittance_view: TextureViewHandle,
    pub(super) sky_view_view: TextureViewHandle,
    pub(super) linear_sampler: SamplerHandle,
}

/// Collect the reflected resource fields of the sky parameter block.
pub(super) fn sky_parameter_resources(
    params_block: &ParameterBlockArtifact,
) -> Vec<MaterialResourceBinding> {
    let mut resources = Vec::new();
    for field in &params_block.fields {
        let (Some(kind), Some(binding)) = (field.kind, field.binding) else {
            continue;
        };
        match kind {
            BindingKindArtifact::SampledTexture => {
                resources.push(MaterialResourceBinding {
                    name: field.name.clone(),
                    binding,
                    kind,
                    resource: MaterialResourceValue::Resource(field.name.clone()),
                });
            }
            BindingKindArtifact::Sampler => {
                resources.push(MaterialResourceBinding {
                    name: field.name.clone(),
                    binding,
                    kind,
                    resource: MaterialResourceValue::Sampler(MaterialSampler::default()),
                });
            }
            _ => {}
        }
    }
    resources
}

/// Resolve one reflected sky parameter resource to its static binding.
pub(super) fn resolve_sky_resource(
    binding: &MaterialResourceBinding,
    resources: &SkyStaticResources,
) -> Result<BindingResource, MaterialError> {
    let resolved = match binding.name.as_str() {
        "transmittanceLut" => BindingResource::TextureView(resources.transmittance_view),
        "skyViewLut" => BindingResource::TextureView(resources.sky_view_view),
        "transmittanceSampler" | "skyViewSampler" => {
            BindingResource::Sampler(resources.linear_sampler)
        }
        other => {
            return Err(MaterialError::Gpu {
                code: "sky.parameter-resource".to_string(),
                message: format!(
                    "sky parameter block '{SKY_PARAMS_BLOCK}' declares unknown resource field '{other}'"
                ),
            });
        }
    };
    Ok(resolved)
}

/// Resolve the static resources bound to sky-family parameter slots. Without
/// atmosphere LUTs the sky-view binding falls back to the shared 1x1 white
/// placeholder so shaders that never sample it stay valid.
fn sky_static_resources(
    textures: &mut GpuTextureCache,
    atmosphere: Option<SkyAtmosphereBinding>,
    device: &Device,
) -> Result<SkyStaticResources, RhiError> {
    let placeholder_view = textures
        .texture(PLACEHOLDER_WHITE_ASSET_ID)
        .map(|texture| texture.view)
        .ok_or_else(|| RhiError::InvalidArgument("placeholder texture is missing".to_string()))?;
    let fallback_sampler = textures.sampler(
        device,
        SamplerDesc {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            address_u: AddressMode::ClampToEdge,
            address_v: AddressMode::ClampToEdge,
            address_w: AddressMode::ClampToEdge,
            ..Default::default()
        },
    )?;
    Ok(SkyStaticResources {
        transmittance_view: atmosphere
            .map(|binding| binding.transmittance_view)
            .unwrap_or(placeholder_view),
        sky_view_view: atmosphere
            .map(|binding| binding.sky_view_view)
            .unwrap_or(placeholder_view),
        linear_sampler: atmosphere
            .map(|binding| binding.linear_sampler)
            .unwrap_or(fallback_sampler),
    })
}

const CLOUD_SLOTS: usize = FORWARD_SCENE_FRAME_VIEW_SLOTS;
const TONEMAP_SLOTS: usize = FORWARD_SCENE_FRAME_VIEW_SLOTS;
const FXAA_SLOTS: usize = FORWARD_SCENE_FRAME_VIEW_SLOTS;
const SKY_SLOTS: usize = FORWARD_SCENE_FRAME_VIEW_SLOTS;
const SSAO_SLOTS: usize = FORWARD_SCENE_FRAME_VIEW_SLOTS;
/// Reflected binding names used by the HDR bloom chain. Single-source stages
/// use the coarse pair; upsample and composite add the detail pair.
pub const BLOOM_SOURCE_TEXTURE_BINDING: &str = "bloomSource";
pub const BLOOM_SOURCE_SAMPLER_BINDING: &str = "bloomSampler";
pub const BLOOM_DETAIL_TEXTURE_BINDING: &str = "bloomDetail";
pub const BLOOM_DETAIL_SAMPLER_BINDING: &str = "bloomDetailSampler";
/// Reflected binding names used by the temporal AA pass.
pub const TAA_SCENE_TEXTURE_BINDING: &str = "taaColor";
pub const TAA_SCENE_SAMPLER_BINDING: &str = "taaColorSampler";
pub const TAA_MOTION_TEXTURE_BINDING: &str = "taaMotion";
pub const TAA_MOTION_SAMPLER_BINDING: &str = "taaMotionSampler";
pub const TAA_HISTORY_TEXTURE_BINDING: &str = "taaHistory";
pub const TAA_HISTORY_SAMPLER_BINDING: &str = "taaHistorySampler";
/// Byte size of the TAA push constant block: texel size plus blend parameters.
pub const TAA_PUSH_BYTES: u32 = 32;
/// Reflected uniform block name used by the motion-vector prepass.
pub const MOTION_VECTOR_PARAMS_BLOCK: &str = "motionParams";
const TAA_SLOTS: usize = FORWARD_SCENE_FRAME_VIEW_SLOTS;
const MOTION_VECTOR_SLOTS: usize = FORWARD_SCENE_FRAME_VIEW_SLOTS;

/// Tunable temporal-AA blend settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TaaSettings {
    /// Current-frame weight for static pixels; lower values accumulate longer.
    pub blend_min: f32,
    /// Current-frame weight for moving pixels; higher values reject ghosts.
    pub blend_max: f32,
    /// Standard-deviation multiplier of the 3x3 YCoCg neighborhood clamp.
    pub clamp_gamma: f32,
}

impl Default for TaaSettings {
    fn default() -> Self {
        Self {
            blend_min: 0.015,
            blend_max: 0.1,
            clamp_gamma: 1.0,
        }
    }
}

impl TaaSettings {
    /// Clamp the tunables to stable ranges.
    pub fn normalized(mut self) -> Self {
        let clamp = |value: f32, fallback: f32, min: f32, max: f32| {
            if value.is_finite() {
                value.clamp(min, max)
            } else {
                fallback
            }
        };
        self.blend_min = clamp(self.blend_min, 0.015, 0.001, 0.25);
        self.blend_max = clamp(self.blend_max, 0.1, self.blend_min, 0.5);
        self.clamp_gamma = clamp(self.clamp_gamma, 1.0, 0.1, 4.0);
        self
    }
}

/// Per-frame and cumulative draw-submission counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubmissionStats {
    /// Camera-visible scene draw calls (forward color plus depth prepass).
    pub scene_draw_calls: u32,
    /// Forward color material batches submitted.
    pub scene_batches: u32,
    /// Forward color draw calls.
    pub forward_draw_calls: u32,
    /// Depth-prepass draw calls.
    pub depth_prepass_draw_calls: u32,
    /// Directional shadow draw calls.
    pub shadow_draw_calls: u32,
    /// Directional shadow batches submitted.
    pub shadow_batches: u32,
    /// Point-light shadow face draw calls.
    pub point_shadow_draw_calls: u32,
    /// Point-light shadow face batches submitted.
    pub point_shadow_batches: u32,
    /// Motion-vector prepass draw calls.
    pub motion_vector_draw_calls: u32,
    /// Temporal AA full-screen draws.
    pub taa_draw_calls: u32,
    /// Material binding switches in the forward color pass.
    pub material_binds: u32,
    /// Scene instances uploaded for this frame.
    pub instances_uploaded: usize,
    /// Effective scene instance capacity.
    pub scene_instance_capacity: usize,
    /// Uploaded shadow casters.
    pub shadow_casters: usize,
    /// Casters kept by each cascade after per-cascade frustum culling.
    pub cascade_casters: [u32; 4],
    /// Casters rejected by each cascade after per-cascade frustum culling.
    pub cascade_culled: [u32; 4],
}

impl SubmissionStats {
    /// Add another frame's counters into this cumulative sum. Capacity fields
    /// keep the latest value instead of accumulating.
    pub fn accumulate(&mut self, other: &Self) {
        self.scene_draw_calls = self.scene_draw_calls.saturating_add(other.scene_draw_calls);
        self.scene_batches = self.scene_batches.saturating_add(other.scene_batches);
        self.forward_draw_calls = self
            .forward_draw_calls
            .saturating_add(other.forward_draw_calls);
        self.depth_prepass_draw_calls = self
            .depth_prepass_draw_calls
            .saturating_add(other.depth_prepass_draw_calls);
        self.shadow_draw_calls = self
            .shadow_draw_calls
            .saturating_add(other.shadow_draw_calls);
        self.shadow_batches = self.shadow_batches.saturating_add(other.shadow_batches);
        self.point_shadow_draw_calls = self
            .point_shadow_draw_calls
            .saturating_add(other.point_shadow_draw_calls);
        self.point_shadow_batches = self
            .point_shadow_batches
            .saturating_add(other.point_shadow_batches);
        self.motion_vector_draw_calls = self
            .motion_vector_draw_calls
            .saturating_add(other.motion_vector_draw_calls);
        self.taa_draw_calls = self.taa_draw_calls.saturating_add(other.taa_draw_calls);
        self.material_binds = self.material_binds.saturating_add(other.material_binds);
        self.instances_uploaded = self
            .instances_uploaded
            .saturating_add(other.instances_uploaded);
        self.scene_instance_capacity = other.scene_instance_capacity;
        self.shadow_casters = self.shadow_casters.saturating_add(other.shadow_casters);
        for index in 0..4 {
            self.cascade_casters[index] =
                self.cascade_casters[index].saturating_add(other.cascade_casters[index]);
            self.cascade_culled[index] =
                self.cascade_culled[index].saturating_add(other.cascade_culled[index]);
        }
    }
}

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
    /// Whether the 2.5D cloud layer is evaluated at all.
    pub cloud_enabled: bool,
    /// Fraction of the sky covered by clouds in [0, 1]; zero disables them.
    pub cloud_coverage: f32,
    /// Extinction applied to the covered area.
    pub cloud_density: f32,
    /// Height of the cloud layer above the camera along +Z in world units.
    pub cloud_layer_height: f32,
    /// Thickness of the cloud layer in world units.
    pub cloud_layer_thickness: f32,
    /// Wind offset per time unit in noise space along world X and Y.
    pub cloud_wind: [f32; 2],
    /// Animation time fed to the wind offset.
    pub cloud_time: f32,
    /// Scale applied to world positions before the noise lookup.
    pub cloud_noise_scale: f32,
    /// Octave persistence of the fractal noise in [0, 1].
    pub cloud_detail: f32,
    /// Albedo tint of the cloud volume.
    pub cloud_color: [f32; 3],
    /// Strength of the forward-scattering lobe toward the sun.
    pub cloud_sun_scatter: f32,
    /// View-direction +Z fade band above the horizon; clouds fade in as
    /// direction.z rises from zero to this value.
    pub cloud_horizon_fade: f32,
    /// Opacity of the directional-light cloud shadow in [0, 1].
    pub cloud_shadow_strength: f32,
    /// World-space size of the XY region covered by the cloud shadow map.
    pub cloud_shadow_region: f32,
    /// Evaluate the sky from the Hillaire atmosphere LUTs instead of the
    /// analytic gradient bands. Ignored until LUTs are bound.
    pub atmosphere_enabled: bool,
    /// Scale applied to sky-view LUT radiance.
    pub atmosphere_intensity: f32,
    /// Height of the atmosphere in metres; must match the LUT generator so the
    /// shader samples the transmittance LUT at the right altitude.
    pub atmosphere_height: f32,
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
            cloud_enabled: false,
            cloud_coverage: 0.45,
            cloud_density: 1.0,
            cloud_layer_height: 900.0,
            cloud_layer_thickness: 320.0,
            cloud_wind: [0.004, 0.0015],
            cloud_time: 0.0,
            cloud_noise_scale: 0.0012,
            cloud_detail: 0.45,
            cloud_color: [0.86, 0.89, 0.94],
            cloud_sun_scatter: 0.65,
            cloud_horizon_fade: 0.12,
            cloud_shadow_strength: 0.7,
            cloud_shadow_region: 320.0,
            atmosphere_enabled: false,
            atmosphere_intensity: 10.0,
            atmosphere_height: 100_000.0,
        }
    }
}

/// Tunable parameters of the volumetric cloud layer.
///
/// The defaults describe a mid-altitude cumulus deck above a 900 m base with a
/// 320 m thick slab, which sits inside the default preview camera frustum.
/// Distances are world units (metres) and `extinction` is the extinction
/// coefficient per metre at unit density.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloudParameters {
    /// World Z of the cloud layer base.
    pub base_height: f32,
    /// Vertical thickness of the cloud layer.
    pub thickness: f32,
    /// Base coverage in [0, 1]; the weather map modulates around it.
    pub coverage: f32,
    /// Extinction coefficient per metre at full density.
    pub extinction: f32,
    /// World-space frequency of the 3D shape noise.
    pub shape_scale: f32,
    /// World-space frequency of the 3D detail noise.
    pub detail_scale: f32,
    /// World-space frequency of the 2D weather map.
    pub weather_scale: f32,
    /// Strength of the detail-noise erosion in [0, 1].
    pub detail_erosion: f32,
    /// Wind offset in world units per second along X and Y.
    pub wind: [f32; 2],
    /// Cloud albedo tint.
    pub albedo: [f32; 3],
    /// Strength of the powder darkening on thin edges in [0, 1].
    pub powder: f32,
    /// Multiplier on the ambient sky light reaching the cloud.
    pub ambient_gain: f32,
    /// Forward scattering anisotropy in (-1, 1).
    pub forward_scattering: f32,
    /// Back scattering anisotropy in (-1, 1).
    pub back_scattering: f32,
    /// Blend between the forward and back lobes in [0, 1].
    pub phase_mix: f32,
    /// Multiplier on the multi-scattering LUT contribution.
    pub multi_scatter: f32,
    /// Primary view-ray march steps (clamped to 8..=128).
    pub march_steps: u32,
    /// Sun-direction light march steps (clamped to 1..=16).
    pub light_steps: u32,
    /// Maximum ray distance in world units.
    pub max_distance: f32,
    /// Temporal history blend weight in [0, 0.99].
    pub history_weight: f32,
    /// World-space XY size of the cloud shadow map region.
    pub shadow_region: f32,
    /// Cloud shadow darkness in [0, 1].
    pub shadow_strength: f32,
    /// Whether the cloud shadow map is evaluated at all.
    pub shadow_enabled: bool,
    /// Sun transmittance tint from the atmosphere LUT at cloud altitude.
    pub sun_transmittance: [f32; 3],
    /// Sky ambient colour reaching the cloud layer.
    pub ambient_color: [f32; 3],
    /// Fraction of the cloud shadow also applied to the environment/IBL term.
    pub ambient_occlusion: f32,
}

impl Default for CloudParameters {
    fn default() -> Self {
        Self {
            base_height: 900.0,
            thickness: 320.0,
            coverage: 0.45,
            extinction: 0.05,
            shape_scale: 0.00055,
            detail_scale: 0.005,
            weather_scale: 0.00025,
            detail_erosion: 0.6,
            wind: [12.0, 4.0],
            albedo: [0.9, 0.92, 0.96],
            powder: 0.45,
            ambient_gain: 0.7,
            forward_scattering: 0.8,
            back_scattering: -0.3,
            phase_mix: 0.5,
            multi_scatter: 1.0,
            march_steps: 64,
            light_steps: 6,
            max_distance: 12000.0,
            history_weight: 0.85,
            shadow_region: 320.0,
            shadow_strength: 0.7,
            shadow_enabled: true,
            sun_transmittance: [1.0, 1.0, 1.0],
            ambient_color: [0.16, 0.18, 0.22],
            ambient_occlusion: 0.35,
        }
    }
}

impl CloudParameters {
    /// Clamp every tunable to the domain the shader and encoder expect.
    pub fn normalized(self) -> Self {
        let defaults = Self::default();
        let finite = |value: f32, fallback: f32| {
            if value.is_finite() { value } else { fallback }
        };
        let channel = |value: f32, fallback: f32| finite(value, fallback).clamp(0.0, 1.0);
        let wind_x = finite(self.wind[0], defaults.wind[0]).clamp(-256.0, 256.0);
        let wind_y = finite(self.wind[1], defaults.wind[1]).clamp(-256.0, 256.0);
        Self {
            base_height: finite(self.base_height, defaults.base_height).clamp(1.0, 20000.0),
            thickness: finite(self.thickness, defaults.thickness).clamp(1.0, 8000.0),
            coverage: channel(self.coverage, defaults.coverage),
            extinction: finite(self.extinction, defaults.extinction).clamp(1.0e-5, 1.0),
            shape_scale: finite(self.shape_scale, defaults.shape_scale).clamp(1.0e-6, 1.0),
            detail_scale: finite(self.detail_scale, defaults.detail_scale).clamp(1.0e-6, 1.0),
            weather_scale: finite(self.weather_scale, defaults.weather_scale).clamp(1.0e-7, 1.0),
            detail_erosion: channel(self.detail_erosion, defaults.detail_erosion),
            wind: [wind_x, wind_y],
            albedo: [
                channel(self.albedo[0], defaults.albedo[0]),
                channel(self.albedo[1], defaults.albedo[1]),
                channel(self.albedo[2], defaults.albedo[2]),
            ],
            powder: channel(self.powder, defaults.powder),
            ambient_gain: finite(self.ambient_gain, defaults.ambient_gain).clamp(0.0, 4.0),
            forward_scattering: finite(self.forward_scattering, defaults.forward_scattering)
                .clamp(-0.95, 0.95),
            back_scattering: finite(self.back_scattering, defaults.back_scattering)
                .clamp(-0.95, 0.95),
            phase_mix: channel(self.phase_mix, defaults.phase_mix),
            multi_scatter: finite(self.multi_scatter, defaults.multi_scatter).clamp(0.0, 4.0),
            march_steps: self.march_steps.clamp(8, 128),
            light_steps: self.light_steps.clamp(1, 16),
            max_distance: finite(self.max_distance, defaults.max_distance).clamp(100.0, 100000.0),
            history_weight: finite(self.history_weight, defaults.history_weight).clamp(0.0, 0.99),
            shadow_region: finite(self.shadow_region, defaults.shadow_region).clamp(16.0, 4096.0),
            shadow_strength: channel(self.shadow_strength, defaults.shadow_strength),
            shadow_enabled: self.shadow_enabled,
            sun_transmittance: [
                finite(self.sun_transmittance[0], defaults.sun_transmittance[0]).clamp(0.0, 4.0),
                finite(self.sun_transmittance[1], defaults.sun_transmittance[1]).clamp(0.0, 4.0),
                finite(self.sun_transmittance[2], defaults.sun_transmittance[2]).clamp(0.0, 4.0),
            ],
            ambient_color: [
                finite(self.ambient_color[0], defaults.ambient_color[0]).clamp(0.0, 16.0),
                finite(self.ambient_color[1], defaults.ambient_color[1]).clamp(0.0, 16.0),
                finite(self.ambient_color[2], defaults.ambient_color[2]).clamp(0.0, 16.0),
            ],
            ambient_occlusion: channel(self.ambient_occlusion, defaults.ambient_occlusion),
        }
    }
}

/// Tunable parameters of the half-resolution screen-space ambient occlusion
/// pair.
///
/// Distances are view-space units (metres in the default scene), so the radius
/// and bias follow the same scale as the geometry rather than a normalized
/// depth range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SsaoParameters {
    /// Sampling radius around each reconstructed surface point.
    pub radius: f32,
    /// Depth bias before a sample counts as an occluder.
    pub bias: f32,
    /// Strength of the occlusion applied to the environment term.
    pub intensity: f32,
    /// View-space depth difference at which the blur stops mixing neighbours.
    pub blur_depth_threshold: f32,
}

impl Default for SsaoParameters {
    fn default() -> Self {
        Self {
            radius: 0.5,
            bias: 0.06,
            intensity: 1.0,
            blur_depth_threshold: 0.5,
        }
    }
}

/// Tunable parameters of the HDR bloom chain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BloomParameters {
    /// Luminance threshold above which highlights contribute to bloom.
    pub threshold: f32,
    /// Soft-knee width that fades the threshold transition.
    pub knee: f32,
    /// Composite strength added on top of the HDR scene color.
    pub intensity: f32,
    /// Weight of the tent-filtered coarse mip during upsampling.
    pub upsample_weight: f32,
}

impl Default for BloomParameters {
    fn default() -> Self {
        Self {
            threshold: 1.0,
            knee: 0.5,
            intensity: 0.25,
            upsample_weight: 1.0,
        }
    }
}

/// Point-light shadow settings owned by the renderer.
///
/// The pipeline config carries the same limits for graph topology; these
/// values drive the per-frame light selection and atlas tiling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointShadowSettings {
    pub enabled: bool,
    /// Number of point lights that receive an atlas slot, clamped to 1..=4.
    pub max_lights: u32,
    /// Square face resolution, clamped to 128 or 256.
    pub face_resolution: u32,
}

impl Default for PointShadowSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            max_lights: 2,
            face_resolution: 256,
        }
    }
}

impl PointShadowSettings {
    /// Clamp the settings to the supported range.
    pub fn normalized(mut self) -> Self {
        self.max_lights = self.max_lights.clamp(1, 4);
        self.face_resolution = if self.face_resolution <= 128 {
            128
        } else {
            256
        };
        self
    }
}

/// One selected point light with its six face matrices.
#[derive(Debug, Clone, Copy)]
struct PointShadowLight {
    matrices: [resonate_math::Mat4; 6],
}

/// Selected point lights for the current frame.
#[derive(Debug, Default)]
struct PointShadowFrame {
    lights: Vec<PointShadowLight>,
    bytes: Vec<u8>,
}

const POINT_SHADOW_NEAR: f32 = 0.05;
const POINT_SHADOW_DEPTH_BIAS: f32 = 0.0015;
const POINT_SHADOW_FACE_DIRECTIONS: [resonate_math::Vec3; 6] = [
    resonate_math::Vec3::new(1.0, 0.0, 0.0),
    resonate_math::Vec3::new(-1.0, 0.0, 0.0),
    resonate_math::Vec3::new(0.0, 1.0, 0.0),
    resonate_math::Vec3::new(0.0, -1.0, 0.0),
    resonate_math::Vec3::new(0.0, 0.0, 1.0),
    resonate_math::Vec3::new(0.0, 0.0, -1.0),
];
const POINT_SHADOW_FACE_UPS: [resonate_math::Vec3; 6] = [
    resonate_math::Vec3::new(0.0, 1.0, 0.0),
    resonate_math::Vec3::new(0.0, 1.0, 0.0),
    resonate_math::Vec3::new(0.0, 0.0, -1.0),
    resonate_math::Vec3::new(0.0, 0.0, 1.0),
    resonate_math::Vec3::new(0.0, 1.0, 0.0),
    resonate_math::Vec3::new(0.0, 1.0, 0.0),
];

/// Select the point lights with the largest on-screen influence and build
/// their six shadow face matrices plus the forward-shader data block.
fn build_point_shadow_frame(
    view: &crate::extract::RenderView,
    settings: PointShadowSettings,
) -> PointShadowFrame {
    let mut frame = PointShadowFrame {
        lights: Vec::new(),
        bytes: vec![0u8; FORWARD_POINT_SHADOW_DATA_BYTES as usize],
    };
    let settings = settings.normalized();
    if !settings.enabled {
        return frame;
    }
    // Buffer indices must match encode_point_lights: only the first
    // FORWARD_MAX_POINT_LIGHTS point lights are uploaded for the frame.
    let mut candidates: Vec<(usize, resonate_math::Vec3, f32, f32)> = Vec::new();
    let mut buffer_index = 0usize;
    for light in &view.lights {
        if let crate::extract::RenderLight::Point {
            position,
            radius,
            intensity,
            ..
        } = *light
        {
            if buffer_index >= FORWARD_MAX_POINT_LIGHTS {
                break;
            }
            let radius = radius.max(1.0e-4);
            let distance = (position - view.world_position).length();
            let influence = intensity.max(0.0) / (distance - radius).max(0.1);
            candidates.push((buffer_index, position, radius, influence));
            buffer_index += 1;
        }
    }
    candidates.sort_by(|left, right| {
        right
            .3
            .total_cmp(&left.3)
            .then_with(|| left.0.cmp(&right.0))
    });
    candidates.truncate(settings.max_lights as usize);
    for (slot, (_, position, radius, _)) in candidates.iter().enumerate() {
        let far = radius.max(POINT_SHADOW_NEAR + 0.1);
        let projection = resonate_math::perspective_rh_reverse_z(
            std::f32::consts::FRAC_PI_2,
            1.0,
            POINT_SHADOW_NEAR,
            Some(far),
        )
        .unwrap_or(resonate_math::Mat4::IDENTITY);
        let mut matrices = [resonate_math::Mat4::IDENTITY; 6];
        for face in 0..6 {
            let target = *position + POINT_SHADOW_FACE_DIRECTIONS[face];
            let view_matrix =
                resonate_math::look_at_rh_zup(*position, target, POINT_SHADOW_FACE_UPS[face])
                    .unwrap_or(resonate_math::Mat4::IDENTITY);
            matrices[face] = projection * view_matrix;
        }
        let base = slot * FORWARD_POINT_SHADOW_ENTRY_BYTES as usize;
        for (face, matrix) in matrices.iter().enumerate() {
            for (column, value) in matrix.cols.iter().enumerate() {
                let offset = base + (face * 4 + column) * 16;
                for (component, scalar) in
                    [value.x, value.y, value.z, value.w].into_iter().enumerate()
                {
                    frame.bytes[offset + component * 4..offset + component * 4 + 4]
                        .copy_from_slice(&scalar.to_le_bytes());
                }
            }
        }
        let params_offset = base + 384;
        // params = [face resolution, atlas tile rows, depth bias, enabled].
        for (index, value) in [
            settings.face_resolution as f32,
            (settings.max_lights * 2) as f32,
            POINT_SHADOW_DEPTH_BIAS,
            1.0,
        ]
        .into_iter()
        .enumerate()
        {
            frame.bytes[params_offset + index * 4..params_offset + index * 4 + 4]
                .copy_from_slice(&value.to_le_bytes());
        }
        let position_offset = base + 400;
        for (index, value) in [position.x, position.y, position.z, *radius]
            .into_iter()
            .enumerate()
        {
            frame.bytes[position_offset + index * 4..position_offset + index * 4 + 4]
                .copy_from_slice(&value.to_le_bytes());
        }
        frame.lights.push(PointShadowLight { matrices });
    }
    frame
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
    #[error(transparent)]
    TextureCache(#[from] crate::texture::TextureCacheError),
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
    #[error("cloud shadow error: {0}")]
    CloudShadow(String),
    #[error("volumetric cloud error: {0}")]
    Cloud(String),
    #[error("ssao error: {0}")]
    Ssao(String),
    #[error("bloom error: {0}")]
    Bloom(String),
    #[error("sky environment error: {0}")]
    Environment(String),
    #[error("motion vector error: {0}")]
    MotionVector(String),
    #[error("taa error: {0}")]
    Taa(String),
}

/// Shared slab buffers and element ranges for one uploaded mesh asset.
///
/// `vertex_buffer` and `index_buffer` are the slab buffers shared by every
/// mesh; `vertex_offset`/`index_offset` locate this mesh inside them.
#[derive(Debug, Clone, Copy)]
pub struct GpuMesh {
    pub vertex_buffer: BufferHandle,
    pub index_buffer: BufferHandle,
    /// First vertex in the shared vertex slab.
    pub vertex_offset: u32,
    pub vertex_count: u32,
    /// First u32 index in the shared index slab.
    pub index_offset: u32,
    pub index_count: u32,
}

pub(super) struct FrameViewResources {
    slots: [GpuMaterial; FORWARD_SCENE_FRAME_VIEW_SLOTS],
    layout: FrameViewLayout,
    cursor: usize,
    /// `[ibl enabled, max prefiltered mip, 0, 0]` written when the shader
    /// declares the optional captured-environment field.
    environment: [f32; 4],
    /// `[cloud shadows enabled, 0, shadow region, 0]` written when the shader
    /// declares the optional cloud field.
    cloud: [f32; 4],
    /// `[ssao enabled, radius, intensity, 0]` written when the shader declares
    /// the optional SSAO field.
    ssao: [f32; 4],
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
            cloud: [0.0; 4],
            ssao: [0.0; 4],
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

    /// Enable the cloud shadow sample for every following frame-view encode.
    /// `region` is the world-space extent covered by the shadow map; a disabled
    /// state writes zero so the shader keeps the factor at 1.0.
    pub(super) fn set_cloud_shadows(&mut self, enabled: bool, strength: f32, region: f32) {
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
    pub(super) fn set_cloud_occlusion(&mut self, occlusion: f32) {
        self.cloud[3] = if occlusion.is_finite() {
            occlusion.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Enable the blurred-AO sample for every following frame-view encode.
    /// Disabled writes zero so the forward shader keeps the factor at 1.0 and
    /// never samples the placeholder descriptor.
    pub(super) fn set_ssao(&mut self, enabled: bool, radius: f32, intensity: f32) {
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
    pub(super) fn prepare_next(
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

/// Motion-vector prepass shader state: a reflected uniform block plus the
/// per-slot scene-instance storage binding.
struct MotionVectorShaderState {
    vertex_module: ShaderModuleHandle,
    fragment_module: ShaderModuleHandle,
    pipeline_layout: PipelineLayoutHandle,
    params_block: ParameterBlockArtifact,
    params_group: u32,
    storage_group: u32,
    uniform_buffers: [BufferHandle; MOTION_VECTOR_SLOTS],
    binding_sets: [BindingSetHandle; MOTION_VECTOR_SLOTS],
}

impl MotionVectorShaderState {
    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        for set in self.binding_sets {
            if let Err(error) = device.destroy_binding_set(set)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        for buffer in self.uniform_buffers {
            if let Err(error) = device.destroy_buffer(buffer)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn field_offset(&self, name: &str) -> Option<u32> {
        self.params_block.field(name).and_then(|field| field.offset)
    }

    fn write_params(
        &self,
        device: &Device,
        slot_index: usize,
        view: &crate::extract::RenderView,
        width: u32,
        height: u32,
    ) -> Result<(), RhiError> {
        let mut bytes = vec![0u8; self.params_block.size_bytes as usize];
        for (index, column) in view.view_proj.cols.iter().enumerate() {
            let name = format!("currentViewProj{index}");
            let offset = self.field_offset(&name).ok_or_else(|| {
                RhiError::InvalidArgument(format!(
                    "motion-vector parameter block is missing field '{name}'"
                ))
            })?;
            write_vec4(
                &mut bytes,
                offset as usize,
                [column.x, column.y, column.z, column.w],
            );
        }
        for (index, column) in view.previous_view_proj.cols.iter().enumerate() {
            let name = format!("previousViewProj{index}");
            let offset = self.field_offset(&name).ok_or_else(|| {
                RhiError::InvalidArgument(format!(
                    "motion-vector parameter block is missing field '{name}'"
                ))
            })?;
            write_vec4(
                &mut bytes,
                offset as usize,
                [column.x, column.y, column.z, column.w],
            );
        }
        let offset = self.field_offset("jitterParams").ok_or_else(|| {
            RhiError::InvalidArgument(
                "motion-vector parameter block is missing field 'jitterParams'".to_string(),
            )
        })?;
        let width = width.max(1) as f32;
        let height = height.max(1) as f32;
        let scale = |value: f32| if value.is_finite() { value } else { 0.0 };
        write_vec4(
            &mut bytes,
            offset as usize,
            [
                scale(view.jitter_pixels[0]) * 2.0 / width,
                scale(view.jitter_pixels[1]) * 2.0 / height,
                scale(view.previous_jitter_pixels[0]) * 2.0 / width,
                scale(view.previous_jitter_pixels[1]) * 2.0 / height,
            ],
        );
        let buffer = self.uniform_buffers[slot_index];
        let mut mapping = device.map_buffer(buffer, 0, bytes.len() as u64)?;
        mapping.copy_from_slice(&bytes);
        mapping.flush()
    }

    fn bind<'a>(&self, encoder: &RenderPassEncoder<'a>, slot_index: usize) -> Result<(), RhiError> {
        let set = self.binding_sets[slot_index];
        // Frame-view parameter blocks use group-1 dynamic offsets; the
        // motion-vector set packs its uniform block at offset zero.
        let dynamic_offsets = [0u32];
        encoder.bind_binding_set(self.params_group, set, &dynamic_offsets)?;
        if self.storage_group != self.params_group {
            encoder.bind_binding_set(self.storage_group, set, &[])?;
        }
        Ok(())
    }
}

/// Three-source fullscreen shader state used by temporal AA: current color,
/// motion vectors, and history.
struct TripleSourceBindingSlot {
    set: BindingSetHandle,
}

struct TripleSourceShaderState {
    vertex_module: ShaderModuleHandle,
    fragment_module: ShaderModuleHandle,
    pipeline_layout: PipelineLayoutHandle,
    binding_layout: BindingLayoutHandle,
    textures: [(u32, u32); 3],
    samplers: [(u32, u32); 3],
    sampler_handles: [SamplerHandle; 3],
    push_stages: ShaderStageFlags,
    push_bytes: u32,
    slots: Vec<TripleSourceBindingSlot>,
}

impl TripleSourceShaderState {
    fn release_sets(&mut self, device: &Device) -> Result<(), RhiError> {
        for slot in self.slots.drain(..) {
            device.destroy_binding_set(slot.set)?;
        }
        Ok(())
    }

    fn ensure_sets(&mut self, device: &Device) -> Result<(), RhiError> {
        if !self.slots.is_empty() {
            return Ok(());
        }
        let mut created = Vec::with_capacity(TAA_SLOTS);
        for _ in 0..TAA_SLOTS {
            match device.create_binding_set(self.binding_layout) {
                Ok(set) => created.push(TripleSourceBindingSlot { set }),
                Err(error) => {
                    for slot in created {
                        let _ = device.destroy_binding_set(slot.set);
                    }
                    return Err(error);
                }
            }
        }
        self.slots = created;
        Ok(())
    }

    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        for slot in self.slots {
            if let Err(error) = device.destroy_binding_set(slot.set)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        for sampler in self.sampler_handles {
            if let Err(error) = device.destroy_sampler(sampler)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn write_source(
        &self,
        device: &Device,
        source: usize,
        view: TextureViewHandle,
    ) -> Result<(), RhiError> {
        let writes = [
            BindingSetWrite::new(
                self.textures[source].0,
                self.textures[source].1,
                0,
                BindingResource::TextureView(view),
            ),
            BindingSetWrite::new(
                self.samplers[source].0,
                self.samplers[source].1,
                0,
                BindingResource::Sampler(self.sampler_handles[source]),
            ),
        ];
        for slot in &self.slots {
            device.update_binding_set(slot.set, &writes)?;
        }
        Ok(())
    }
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

    /// Point every rotated binding set at `view` and the pass sampler.
    fn write_source(&self, device: &Device, view: TextureViewHandle) -> Result<(), RhiError> {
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
        for slot in &self.slots {
            device.update_binding_set(slot.set, &writes)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct DualSourceBindingSlot {
    set: BindingSetHandle,
}

/// Fullscreen sampled-pass shader state with two sampled sources, used by the
/// depth-aware SSAO blur. Each source keeps its own sampler: the raw AO source
/// is filtered linearly while the depth source is point-sampled so a blur tap
/// never interpolates across a depth discontinuity.
struct DualSourceShaderState {
    vertex_module: ShaderModuleHandle,
    fragment_module: ShaderModuleHandle,
    pipeline_layout: PipelineLayoutHandle,
    textures: [(u32, u32); 2],
    samplers: [(u32, u32); 2],
    sampler_handles: [SamplerHandle; 2],
    push_stages: ShaderStageFlags,
    push_bytes: u32,
    slots: Vec<DualSourceBindingSlot>,
}

impl DualSourceShaderState {
    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        for slot in self.slots {
            if let Err(error) = device.destroy_binding_set(slot.set)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        for sampler in self.sampler_handles {
            if let Err(error) = device.destroy_sampler(sampler)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Point every rotated binding set of one source at `view` and its sampler.
    fn write_source(
        &self,
        device: &Device,
        source: usize,
        view: TextureViewHandle,
    ) -> Result<(), RhiError> {
        let writes = [
            BindingSetWrite::new(
                self.textures[source].0,
                self.textures[source].1,
                0,
                BindingResource::TextureView(view),
            ),
            BindingSetWrite::new(
                self.samplers[source].0,
                self.samplers[source].1,
                0,
                BindingResource::Sampler(self.sampler_handles[source]),
            ),
        ];
        for slot in &self.slots {
            device.update_binding_set(slot.set, &writes)?;
        }
        Ok(())
    }
}

/// One fullscreen single-source stage of the bloom chain.
///
/// Each stage owns its shader state, lazily created source view and pipeline
/// for the current render pass. Sources are transient graph textures whose
/// handles only change after a resolution change, so rebinding happens outside
/// the steady-state frame path.
struct FullscreenStage {
    shader: Option<FullscreenShaderState>,
    pass: Option<PassId>,
    pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    resource: Option<ResourceId>,
    texture: Option<TextureHandle>,
    view: Option<TextureViewHandle>,
}

impl FullscreenStage {
    fn new() -> Self {
        Self {
            shader: None,
            pass: None,
            pipeline: None,
            resource: None,
            texture: None,
            view: None,
        }
    }

    fn invalidate(&mut self) {
        self.pipeline = None;
        self.texture = None;
    }

    fn set_source(&mut self, device: &Device, texture: TextureHandle) -> Result<(), RhiError> {
        if self.texture == Some(texture) && self.view.is_some() {
            return Ok(());
        }
        let view = create_sampled_source_view(device, texture)?;
        let Some(state) = self.shader.as_ref() else {
            device.destroy_texture_view(view)?;
            return Ok(());
        };
        if let Err(error) = state.write_source(device, view) {
            let _ = device.destroy_texture_view(view);
            return Err(error);
        }
        self.texture = Some(texture);
        if let Some(previous) = self.view.replace(view) {
            device.destroy_texture_view(previous)?;
        }
        Ok(())
    }

    fn refresh(
        &mut self,
        device: &Device,
        resources: &crate::execution::RenderResources,
    ) -> Result<(), RhiError> {
        if let Some(resource) = self.resource
            && let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture())
        {
            self.set_source(device, texture)?;
        }
        Ok(())
    }

    /// Rebind the source descriptor to `placeholder` and drop the cached view
    /// so the sampled target can be destroyed.
    fn release_source(
        &mut self,
        device: &Device,
        placeholder: TextureViewHandle,
    ) -> Result<(), RhiError> {
        if self.view.is_none() {
            return Ok(());
        }
        if let Some(state) = self.shader.as_ref() {
            state.write_source(device, placeholder)?;
        }
        self.texture = None;
        if let Some(view) = self.view.take() {
            device.destroy_texture_view(view)?;
        }
        Ok(())
    }

    fn ensure_pipeline(
        &mut self,
        cache: &mut RenderPipelineCache,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        let state = self
            .shader
            .as_ref()
            .ok_or_else(|| RhiError::InvalidArgument("fullscreen stage has no shader".into()))?;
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
        let pipeline = cache.graphics_pipeline(device, desc)?;
        self.pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn record(
        &self,
        encoder: &RenderPassEncoder<'_>,
        pipeline: GraphicsPipelineHandle,
        slot_index: usize,
        area: Rect2D,
        push: &[u8],
    ) -> Result<(), RhiError> {
        let state = self
            .shader
            .as_ref()
            .ok_or_else(|| RhiError::InvalidArgument("fullscreen stage has no shader".into()))?;
        encoder.set_graphics_pipeline(pipeline)?;
        encoder.bind_binding_set(state.texture_group, state.slots[slot_index].set, &[])?;
        if state.sampler_group != state.texture_group {
            encoder.bind_binding_set(state.sampler_group, state.slots[slot_index].set, &[])?;
        }
        encoder.push_constants(state.push_stages, 0, push)?;
        set_scene_viewport(encoder, area)?;
        encoder.draw(3, 1, 0, 0)
    }

    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        // Binding sets reference the source views, so release them first.
        if let Some(shader) = self.shader
            && let Err(error) = shader.destroy(device)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        if let Some(view) = self.view
            && let Err(error) = device.destroy_texture_view(view)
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

/// One fullscreen dual-source stage (tent upsample or composite).
struct DualSourceStage {
    shader: Option<DualSourceShaderState>,
    pass: Option<PassId>,
    pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    resources: [Option<ResourceId>; 2],
    textures: [Option<TextureHandle>; 2],
    views: [Option<TextureViewHandle>; 2],
}

impl DualSourceStage {
    fn new() -> Self {
        Self {
            shader: None,
            pass: None,
            pipeline: None,
            resources: [None, None],
            textures: [None, None],
            views: [None, None],
        }
    }

    fn invalidate(&mut self) {
        self.pipeline = None;
        self.textures = [None, None];
    }

    fn set_source(
        &mut self,
        device: &Device,
        index: usize,
        texture: TextureHandle,
    ) -> Result<(), RhiError> {
        if self.textures[index] == Some(texture) && self.views[index].is_some() {
            return Ok(());
        }
        let view = create_sampled_source_view(device, texture)?;
        let Some(state) = self.shader.as_ref() else {
            device.destroy_texture_view(view)?;
            return Ok(());
        };
        if let Err(error) = state.write_source(device, index, view) {
            let _ = device.destroy_texture_view(view);
            return Err(error);
        }
        self.textures[index] = Some(texture);
        if let Some(previous) = self.views[index].replace(view) {
            device.destroy_texture_view(previous)?;
        }
        Ok(())
    }

    fn refresh(
        &mut self,
        device: &Device,
        resources: &crate::execution::RenderResources,
    ) -> Result<(), RhiError> {
        for index in 0..2 {
            if let Some(resource) = self.resources[index]
                && let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture())
            {
                self.set_source(device, index, texture)?;
            }
        }
        Ok(())
    }

    /// Rebind each bound source descriptor to `placeholder` and drop the
    /// cached views so the sampled targets can be destroyed.
    fn release_sources(
        &mut self,
        device: &Device,
        placeholder: TextureViewHandle,
    ) -> Result<(), RhiError> {
        for index in 0..2 {
            if self.views[index].is_none() {
                continue;
            }
            if let Some(state) = self.shader.as_ref() {
                state.write_source(device, index, placeholder)?;
            }
            self.textures[index] = None;
            if let Some(view) = self.views[index].take() {
                device.destroy_texture_view(view)?;
            }
        }
        Ok(())
    }

    fn ensure_pipeline(
        &mut self,
        cache: &mut RenderPipelineCache,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        let state = self
            .shader
            .as_ref()
            .ok_or_else(|| RhiError::InvalidArgument("dual-source stage has no shader".into()))?;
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
        let pipeline = cache.graphics_pipeline(device, desc)?;
        self.pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn record(
        &self,
        encoder: &RenderPassEncoder<'_>,
        pipeline: GraphicsPipelineHandle,
        slot_index: usize,
        area: Rect2D,
        push: &[u8],
    ) -> Result<(), RhiError> {
        let state = self
            .shader
            .as_ref()
            .ok_or_else(|| RhiError::InvalidArgument("dual-source stage has no shader".into()))?;
        encoder.set_graphics_pipeline(pipeline)?;
        let group = state.textures[0].0;
        encoder.bind_binding_set(group, state.slots[slot_index].set, &[])?;
        if state.textures[1].0 != group {
            encoder.bind_binding_set(state.textures[1].0, state.slots[slot_index].set, &[])?;
        }
        encoder.push_constants(state.push_stages, 0, push)?;
        set_scene_viewport(encoder, area)?;
        encoder.draw(3, 1, 0, 0)
    }

    fn destroy(self, device: &Device) -> Result<(), RhiError> {
        let mut first_error = None;
        if let Some(shader) = self.shader
            && let Err(error) = shader.destroy(device)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
        for view in self.views.into_iter().flatten() {
            if let Err(error) = device.destroy_texture_view(view)
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

/// Reflection contract for a fullscreen pass with two sampled sources.
struct DualSourcePassSpec {
    label: &'static str,
    sources: [(&'static str, &'static str); 2],
    filters: [resonate_rhi::FilterMode; 2],
    push_bytes: u32,
    error: fn(String) -> SceneRendererError,
}

/// Reflection contract for a fullscreen sampled pass.
struct FullscreenPassSpec {
    label: &'static str,
    texture_binding: &'static str,
    sampler_binding: &'static str,
    /// Minimum push-constant bytes the shader must declare; `None` rejects any
    /// push constants.
    push_bytes: Option<u32>,
    sampler_filter: resonate_rhi::FilterMode,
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

/// Create a single-mip sampled view for a color or depth texture. The SSAO
/// passes sample prepass depth, which needs the depth aspect.
fn create_sampled_source_view(
    device: &Device,
    texture: TextureHandle,
) -> Result<TextureViewHandle, RhiError> {
    let desc = device.texture_desc(texture)?;
    if desc.dimension != TextureDimension::D2 {
        return Err(RhiError::InvalidArgument(
            "SSAO sources must be 2D textures".to_string(),
        ));
    }
    device.create_texture_view(TextureViewDesc {
        texture,
        view_type: TextureViewType::D2,
        format: None,
        aspect: if desc.format.is_depth_stencil() {
            TextureAspect::Depth
        } else {
            TextureAspect::Color
        },
        base_mip_level: 0,
        mip_level_count: 1,
        base_array_layer: 0,
        array_layer_count: 1,
    })
}

/// Bind one TAA sampled source, recreating its view only when the graph
/// texture handle changes.
#[allow(clippy::too_many_arguments)]
fn set_taa_source(
    device: &Device,
    shader: Option<&TripleSourceShaderState>,
    source: usize,
    resource: Option<ResourceId>,
    resources: &crate::execution::RenderResources,
    texture_slot: &mut Option<TextureHandle>,
    view_slot: &mut Option<TextureViewHandle>,
) -> Result<(), RhiError> {
    let Some(resource) = resource else {
        return Ok(());
    };
    let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture()) else {
        return Ok(());
    };
    if *texture_slot == Some(texture) && view_slot.is_some() {
        return Ok(());
    }
    let view = create_sampled_source_view(device, texture)?;
    if let Some(shader) = shader
        && let Err(error) = shader.write_source(device, source, view)
    {
        let _ = device.destroy_texture_view(view);
        return Err(error);
    }
    *texture_slot = Some(texture);
    if let Some(previous) = view_slot.replace(view) {
        device.destroy_texture_view(previous)?;
    }
    Ok(())
}

/// Copy a `float4` into a little-endian push-constant buffer.
fn write_vec4(bytes: &mut [u8], offset: usize, values: [f32; 4]) {
    for (index, value) in values.iter().enumerate() {
        let start = offset + index * 4;
        bytes[start..start + 4].copy_from_slice(&value.to_le_bytes());
    }
}

/// Build the 64-byte bloom push block: `texel` then one parameter vector.
fn bloom_push(size: u32, texel: [f32; 2], params0: [f32; 4]) -> Vec<u8> {
    let mut push = vec![0u8; size as usize];
    write_vec4(&mut push, 0, [texel[0], texel[1], 0.0, 0.0]);
    write_vec4(&mut push, 16, params0);
    push
}

/// Point every rotated binding set of a fullscreen pass at `texture` and drop
/// the previously sampled view. `None` leaves the current binding untouched.
#[allow(clippy::too_many_arguments)]
fn set_fullscreen_source(
    device: &Device,
    shader: &mut Option<FullscreenShaderState>,
    bound_texture: &mut Option<TextureHandle>,
    bound_view: &mut Option<TextureViewHandle>,
    texture: Option<TextureHandle>,
    label: &str,
    allow_depth: bool,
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
    let is_depth = texture_desc.format.is_depth_stencil();
    if is_depth && !allow_depth {
        return Err(error(format!("{label} source must be a color texture")));
    }
    let new_view = device.create_texture_view(resonate_rhi::TextureViewDesc {
        texture,
        view_type: resonate_rhi::TextureViewType::D2,
        format: None,
        aspect: if is_depth {
            resonate_rhi::TextureAspect::Depth
        } else {
            resonate_rhi::TextureAspect::Color
        },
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

/// Rebind a fullscreen pass source to `placeholder` and drop its cached view
/// so the sampled texture can be destroyed.
fn release_fullscreen_source(
    device: &Device,
    shader: &Option<FullscreenShaderState>,
    bound_texture: &mut Option<TextureHandle>,
    bound_view: &mut Option<TextureViewHandle>,
    placeholder: TextureViewHandle,
) -> Result<(), RhiError> {
    if bound_view.is_none() {
        *bound_texture = None;
        return Ok(());
    }
    if let Some(state) = shader.as_ref() {
        state.write_source(device, placeholder)?;
    }
    *bound_texture = None;
    if let Some(view) = bound_view.take() {
        device.destroy_texture_view(view)?;
    }
    Ok(())
}

/// Static texture and sampler handles shared by the three volumetric cloud
/// passes. Dynamic graph targets (depth, history, cloud result) are bound
/// separately through [`CloudPassState::update_dynamic_texture`].
struct CloudStaticResources {
    shape_view: TextureViewHandle,
    detail_view: TextureViewHandle,
    weather_view: TextureViewHandle,
    scatter_view: TextureViewHandle,
    placeholder_view: TextureViewHandle,
    linear_sampler: SamplerHandle,
    nearest_sampler: SamplerHandle,
}

/// One volumetric cloud pass: shader modules, pipeline layout and the rotating
/// parameter-block slots that hold the reflected `cloudParams` block.
struct CloudPassState {
    vertex_module: ShaderModuleHandle,
    fragment_module: ShaderModuleHandle,
    pipeline_layout: PipelineLayoutHandle,
    params_block: ParameterBlockArtifact,
    slots: Vec<GpuMaterial>,
    /// Reflected binding numbers of the graph-target texture fields.
    dynamic_bindings: Vec<(String, u32)>,
}

impl CloudPassState {
    fn write_parameters(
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

    fn bind(&self, encoder: &RenderPassEncoder<'_>, slot: usize) -> Result<(), RhiError> {
        let material = self.slots.get(slot).ok_or_else(|| {
            RhiError::InvalidArgument(format!("cloud parameter slot {slot} is out of range"))
        })?;
        material.bind(encoder)
    }

    fn update_dynamic_texture(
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

    fn destroy(self, device: &Device) -> Result<(), RhiError> {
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
fn resolve_cloud_resource(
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

    fn bind(&self, encoder: &RenderPassEncoder<'_>, slot: usize) -> Result<(), RhiError> {
        self.frame_view.bind_slot(encoder, slot)?;
        self.params_slots[slot].bind(encoder)
    }

    /// Rebind one optional resource field on every parameter slot. Cooked
    /// shaders that predate the field simply skip the update.
    fn update_resource(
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
    slab: MeshSlab,
    draw_plan: Option<SceneDrawPlan>,
    csm_settings: CsmSettings,
    frame_stats: SubmissionStats,
    cumulative_submission_stats: SubmissionStats,
    textures: GpuTextureCache,
    forward_pass: PassId,
    depth_prepass_pass: Option<PassId>,
    motion_shader: Option<MotionVectorShaderState>,
    motion_pass: Option<PassId>,
    motion_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    taa_shader: Option<TripleSourceShaderState>,
    taa_pass: Option<PassId>,
    taa_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    taa_scene_resource: Option<ResourceId>,
    taa_motion_resource: Option<ResourceId>,
    taa_history_resource: Option<ResourceId>,
    taa_scene_texture: Option<TextureHandle>,
    taa_motion_texture: Option<TextureHandle>,
    taa_history_texture: Option<TextureHandle>,
    taa_scene_view: Option<TextureViewHandle>,
    taa_motion_view: Option<TextureViewHandle>,
    taa_history_view: Option<TextureViewHandle>,
    taa_settings: TaaSettings,
    history_reset_requested: bool,
    last_taa_extent: Option<ViewportExtent>,
    last_taa_frame: Option<u64>,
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
    atmosphere: Option<SkyAtmosphereBinding>,
    cloud_shadow_shader: Option<SkyShaderState>,
    cloud_shadow_pass: Option<PassId>,
    cloud_shadow_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    cloud_shadow_texture: Option<TextureHandle>,
    cloud_parameters: CloudParameters,
    cloud_march_shader: Option<CloudPassState>,
    cloud_composite_shader: Option<CloudPassState>,
    cloud_shadow_volumetric_shader: Option<CloudPassState>,
    cloud_march_pass: Option<PassId>,
    cloud_composite_pass: Option<PassId>,
    cloud_march_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    cloud_composite_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    cloud_shadow_volumetric_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    cloud_depth_resource: Option<ResourceId>,
    cloud_history_resource: Option<ResourceId>,
    cloud_output_resource: Option<ResourceId>,
    cloud_depth_texture: Option<TextureHandle>,
    cloud_history_texture: Option<TextureHandle>,
    cloud_output_texture: Option<TextureHandle>,
    cloud_depth_view: Option<TextureViewHandle>,
    cloud_history_view: Option<TextureViewHandle>,
    cloud_output_view: Option<TextureViewHandle>,
    /// Placeholder view the cloud pass descriptor sets start bound to; reused
    /// when graph-target views are released before a resize.
    cloud_placeholder_view: Option<TextureViewHandle>,
    cloud_history_reset_requested: bool,
    last_cloud_extent: Option<ViewportExtent>,
    last_cloud_frame: Option<u64>,
    ssao_shader: Option<FullscreenShaderState>,
    ssao_pass: Option<PassId>,
    ssao_blur_shader: Option<DualSourceShaderState>,
    ssao_blur_pass: Option<PassId>,
    ssao_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    ssao_blur_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    ssao_depth_resource: Option<ResourceId>,
    ssao_raw_resource: Option<ResourceId>,
    ssao_resource: Option<ResourceId>,
    ssao_depth_texture: Option<TextureHandle>,
    ssao_depth_view: Option<TextureViewHandle>,
    ssao_raw_texture: Option<TextureHandle>,
    ssao_raw_view: Option<TextureViewHandle>,
    ssao_bound_texture: Option<TextureHandle>,
    ssao_parameters: SsaoParameters,
    point_shadow_settings: PointShadowSettings,
    point_shadow_pass: Option<PassId>,
    point_shadow_resource: Option<ResourceId>,
    point_shadow_bound_texture: Option<TextureHandle>,
    point_shadow_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    bloom_prefilter: FullscreenStage,
    bloom_down: [FullscreenStage; 2],
    bloom_up: [DualSourceStage; 2],
    bloom_composite: DualSourceStage,
    bloom_parameters: BloomParameters,
    tonemap_resource: Option<ResourceId>,
    sky_parameters: SkyParameters,
    scene_viewport: Option<ViewportExtent>,
    scene_exposure: f32,
    pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    depth_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    shadow_pipeline: Option<(RenderPassHandle, GraphicsPipelineHandle)>,
    prepared_frame: Option<PreparedFrame>,
    prepared_pass_slot: Option<(usize, ViewportExtent)>,
    prepared_compute: Option<PreparedComputeFrame>,
    frame_slot: Option<usize>,
    cull_dispatched: bool,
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
        cleanup_on_error!(textures.ensure_material_placeholders(device, queue));
        let block = cleanup_on_error!(validate_material_contract(
            material.definition(),
            &shaders.layout
        ));
        let material_block = block.clone();
        let scene_bindings =
            cleanup_on_error!(SceneBindingLayout::resolve(&shaders.layout, binding_names));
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
        let slab = match MeshSlab::new(device) {
            Ok(slab) => slab,
            Err(error) => {
                let _ = gpu_material.destroy(device);
                let _ = frame_view.destroy(device);
                let _ = pass_buffers.destroy(device);
                let _ = textures.destroy(device);
                let _ = pipeline_cache.destroy(device);
                return match error {
                    MeshSlabError::Rhi(error) => Err(error.into()),
                    other => Err(SceneRendererError::Scene(other.to_string())),
                };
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
            slab,
            draw_plan: None,
            csm_settings: CsmSettings::default(),
            frame_stats: SubmissionStats::default(),
            cumulative_submission_stats: SubmissionStats::default(),
            textures,
            forward_pass,
            depth_prepass_pass: None,
            motion_shader: None,
            motion_pass: None,
            motion_pipeline: None,
            taa_shader: None,
            taa_pass: None,
            taa_pipeline: None,
            taa_scene_resource: None,
            taa_motion_resource: None,
            taa_history_resource: None,
            taa_scene_texture: None,
            taa_motion_texture: None,
            taa_history_texture: None,
            taa_scene_view: None,
            taa_motion_view: None,
            taa_history_view: None,
            taa_settings: TaaSettings::default(),
            history_reset_requested: false,
            last_taa_extent: None,
            last_taa_frame: None,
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
            atmosphere: None,
            cloud_shadow_shader: None,
            cloud_shadow_pass: None,
            cloud_shadow_pipeline: None,
            cloud_shadow_texture: None,
            cloud_parameters: CloudParameters::default(),
            cloud_march_shader: None,
            cloud_composite_shader: None,
            cloud_shadow_volumetric_shader: None,
            cloud_march_pass: None,
            cloud_composite_pass: None,
            cloud_march_pipeline: None,
            cloud_composite_pipeline: None,
            cloud_shadow_volumetric_pipeline: None,
            cloud_depth_resource: None,
            cloud_history_resource: None,
            cloud_output_resource: None,
            cloud_depth_texture: None,
            cloud_history_texture: None,
            cloud_output_texture: None,
            cloud_depth_view: None,
            cloud_history_view: None,
            cloud_output_view: None,
            cloud_placeholder_view: None,
            cloud_history_reset_requested: false,
            last_cloud_extent: None,
            last_cloud_frame: None,
            ssao_shader: None,
            ssao_pass: None,
            ssao_blur_shader: None,
            ssao_blur_pass: None,
            ssao_pipeline: None,
            ssao_blur_pipeline: None,
            ssao_depth_resource: None,
            ssao_raw_resource: None,
            ssao_resource: None,
            ssao_depth_texture: None,
            ssao_depth_view: None,
            ssao_raw_texture: None,
            ssao_raw_view: None,
            ssao_bound_texture: None,
            ssao_parameters: SsaoParameters::default(),
            point_shadow_settings: PointShadowSettings::default(),
            point_shadow_pass: None,
            point_shadow_resource: None,
            point_shadow_bound_texture: None,
            point_shadow_pipeline: None,
            bloom_prefilter: FullscreenStage::new(),
            bloom_down: [FullscreenStage::new(), FullscreenStage::new()],
            bloom_up: [DualSourceStage::new(), DualSourceStage::new()],
            bloom_composite: DualSourceStage::new(),
            bloom_parameters: BloomParameters::default(),
            tonemap_resource: None,
            sky_parameters: SkyParameters::default(),
            scene_viewport: None,
            scene_exposure: 1.0,
            pipeline: None,
            depth_pipeline: None,
            shadow_pipeline: None,
            prepared_frame: None,
            prepared_pass_slot: None,
            prepared_compute: None,
            frame_slot: None,
            cull_dispatched: false,
            meshes: BTreeMap::new(),
            packet: None,
            tint: [0.0; 4],
        })
    }

    /// Capacity/truncation diagnostics from the most recently prepared view.
    pub fn capacity_stats(&self) -> RenderCapacityStats {
        self.pass_buffers.capacity_stats()
    }

    /// Counters from the most recently recorded frame.
    pub fn submission_stats(&self) -> SubmissionStats {
        self.frame_stats
    }

    /// Counters accumulated over completed frames plus the current frame.
    pub fn cumulative_submission_stats(&self) -> SubmissionStats {
        let mut total = self.cumulative_submission_stats;
        total.accumulate(&self.frame_stats);
        total
    }

    /// Configure the per-view scene instance capacity. Must be called before
    /// frames are recorded or after in-flight work has drained.
    pub fn set_scene_instance_capacity(
        &mut self,
        device: &Device,
        capacity: usize,
    ) -> Result<(), RhiError> {
        self.pass_buffers
            .set_scene_instance_capacity(device, capacity)?;
        self.prepared_frame = None;
        self.prepared_pass_slot = None;
        self.prepared_compute = None;
        self.rebuild_draw_plan();
        Ok(())
    }

    /// Configure directional cascade settings. Must be called before frames
    /// are recorded or after in-flight work has drained.
    pub fn set_csm_settings(
        &mut self,
        device: &Device,
        settings: CsmSettings,
    ) -> Result<(), RhiError> {
        self.pass_buffers.set_csm_settings(device, settings)?;
        self.csm_settings = self.pass_buffers.csm_settings();
        self.prepared_frame = None;
        self.prepared_pass_slot = None;
        self.prepared_compute = None;
        self.rebuild_draw_plan();
        Ok(())
    }

    /// Active cascade shadow-map settings.
    pub fn csm_settings(&self) -> CsmSettings {
        self.csm_settings
    }

    /// Request one history reset on the next recorded TAA pass. Hosts call
    /// this after resolution, quality, or camera-cut changes.
    pub fn request_history_reset(&mut self) {
        self.history_reset_requested = true;
    }

    /// Configure temporal-AA blend settings.
    pub fn set_taa_settings(&mut self, settings: TaaSettings) {
        self.taa_settings = settings.normalized();
    }

    /// Current temporal-AA blend settings.
    pub fn taa_settings(&self) -> TaaSettings {
        self.taa_settings
    }

    fn rebuild_draw_plan(&mut self) {
        self.draw_plan = self.build_draw_plan();
        if let Some(plan) = &self.draw_plan {
            self.frame_stats.instances_uploaded = plan.instances_uploaded;
            self.frame_stats.scene_instance_capacity = self.pass_buffers.scene_instance_capacity();
            self.frame_stats.shadow_casters = plan.shadow_caster_count;
        }
    }

    fn build_draw_plan(&self) -> Option<SceneDrawPlan> {
        let view = self.packet.as_ref()?.primary_view()?;
        let capacity = self.pass_buffers.scene_instance_capacity();
        let gpu_cull = self.visibility_cull.is_some() && self.visibility_cull_pass.is_some();
        let shadow_enabled = self.shadow_pass.is_some() && self.shadow_shader.is_some();
        let point_shadows_enabled =
            self.point_shadow_pass.is_some() && self.point_shadow_settings.normalized().enabled;
        let materials = &self.materials;
        let meshes = &self.meshes;
        Some(build_scene_draw_plan(
            view,
            capacity,
            gpu_cull,
            shadow_enabled,
            point_shadows_enabled,
            self.csm_settings,
            |id| materials.contains_key(&id),
            |id| {
                meshes.get(&id).map(|mesh| MeshDrawInfo {
                    index_count: mesh.index_count,
                    index_offset: mesh.index_offset,
                    vertex_offset: mesh.vertex_offset,
                })
            },
        ))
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
        self.rebuild_draw_plan();
        Ok(())
    }

    /// Remove a registered material variant and destroy its GPU resources.
    pub fn remove_material(&mut self, device: &Device, asset_id: u64) -> Result<bool, RhiError> {
        if let Some(material) = self.materials.remove(&asset_id) {
            material.gpu_material.destroy(device)?;
            self.rebuild_draw_plan();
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
        self.rebuild_draw_plan();
        Ok(())
    }

    /// Configure the optional compute pass that culls scene instances and
    /// writes indirect draw arguments.
    pub fn set_visibility_cull_pass(&mut self, pass: Option<PassId>) {
        self.visibility_cull_pass = pass;
        self.rebuild_draw_plan();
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
        self.rebuild_draw_plan();
        Ok(())
    }

    /// Configure the optional directional shadow depth pass.
    pub fn set_shadow_pass(&mut self, pass: Option<PassId>) {
        self.shadow_pass = pass;
        self.rebuild_draw_plan();
    }

    /// Configure the motion-vector prepass shader pair used by temporal AA.
    pub fn set_motion_vector_shader(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
    ) -> Result<(), SceneRendererError> {
        let error = SceneRendererError::MotionVector;
        if vertex.stage != ShaderStageKind::Vertex || fragment.stage != ShaderStageKind::Fragment {
            return Err(error(
                "motion-vector shader pair must contain vertex and fragment stages".to_string(),
            ));
        }
        let merged = ShaderLayoutArtifact::merge(&[&vertex.layout, &fragment.layout])?;
        let params_block = merged
            .parameter_blocks
            .iter()
            .find(|block| block.name == MOTION_VECTOR_PARAMS_BLOCK)
            .cloned()
            .ok_or_else(|| {
                error(format!(
                    "motion-vector shader is missing the '{MOTION_VECTOR_PARAMS_BLOCK}' block"
                ))
            })?;
        let uniform = merged
            .parameter_block_uniform_binding(&params_block)
            .ok_or_else(|| {
                error(format!(
                    "motion-vector parameter block '{MOTION_VECTOR_PARAMS_BLOCK}' has no uniform binding"
                ))
            })?;
        for name in [
            "currentViewProj0",
            "currentViewProj1",
            "currentViewProj2",
            "currentViewProj3",
            "previousViewProj0",
            "previousViewProj1",
            "previousViewProj2",
            "previousViewProj3",
            "jitterParams",
        ] {
            let field = params_block.field(name).ok_or_else(|| {
                error(format!(
                    "motion-vector parameter block is missing field '{name}'"
                ))
            })?;
            if field.slang_type != "float4" || field.offset.is_none() {
                return Err(error(format!(
                    "motion-vector parameter field '{name}' must be a reflected float4"
                )));
            }
        }
        let storage = merged
            .bindings
            .iter()
            .find(|binding| binding.name == self.binding_names.scene_instances)
            .ok_or_else(|| {
                error(format!(
                    "motion-vector shader is missing storage binding '{}'",
                    self.binding_names.scene_instances
                ))
            })?;
        let scene_binding = self.scene_bindings.scene_instances;
        if storage.kind != BindingKindArtifact::StorageBuffer
            || storage.group != scene_binding.group
            || storage.binding != scene_binding.binding
            || storage.count != 1
            || storage.dynamic_offset
        {
            return Err(error(format!(
                "motion-vector binding '{}' must match the sceneInstances slot ({}, {})",
                storage.name, scene_binding.group, scene_binding.binding
            )));
        }
        if merged.bindings.len() != 2 {
            return Err(error(format!(
                "motion-vector shader must declare exactly two bindings, found {}",
                merged.bindings.len()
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
        let mut uniform_buffers = Vec::with_capacity(MOTION_VECTOR_SLOTS);
        let mut binding_sets = Vec::with_capacity(MOTION_VECTOR_SLOTS);
        let created = (|| -> Result<(), RhiError> {
            for _ in 0..MOTION_VECTOR_SLOTS {
                let buffer = device.create_buffer(BufferDesc {
                    size: params_block.size_bytes as u64,
                    usage: BufferUsage::UNIFORM,
                    memory: MemoryKind::Upload,
                    initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
                })?;
                uniform_buffers.push(buffer);
            }
            for (slot_index, &uniform_buffer) in uniform_buffers.iter().enumerate() {
                let set = device.create_binding_set(binding_layout)?;
                let writes = [
                    BindingSetWrite::new(
                        uniform.group,
                        uniform.binding,
                        0,
                        BindingResource::Buffer {
                            buffer: uniform_buffer,
                            offset: 0,
                            size: params_block.size_bytes as u64,
                        },
                    ),
                    BindingSetWrite::new(
                        scene_binding.group,
                        scene_binding.binding,
                        0,
                        BindingResource::Buffer {
                            buffer: self.pass_buffers.instance_buffer(slot_index),
                            offset: 0,
                            size: self.pass_buffers.scene_instance_capacity() as u64
                                * super::lighting::FORWARD_SCENE_INSTANCE_BYTES as u64,
                        },
                    ),
                ];
                if let Err(cause) = device.update_binding_set(set, &writes) {
                    let _ = device.destroy_binding_set(set);
                    return Err(cause);
                }
                binding_sets.push(set);
            }
            Ok(())
        })();
        if let Err(cause) = created {
            for set in binding_sets {
                let _ = device.destroy_binding_set(set);
            }
            for buffer in uniform_buffers {
                let _ = device.destroy_buffer(buffer);
            }
            return Err(cause.into());
        }
        let uniform_buffers: [BufferHandle; MOTION_VECTOR_SLOTS] = uniform_buffers
            .try_into()
            .expect("created MOTION_VECTOR_SLOTS uniform buffers");
        let binding_sets: [BindingSetHandle; MOTION_VECTOR_SLOTS] = binding_sets
            .try_into()
            .expect("created MOTION_VECTOR_SLOTS binding sets");
        if let Some(previous) = self.motion_shader.replace(MotionVectorShaderState {
            vertex_module,
            fragment_module,
            pipeline_layout,
            params_block,
            params_group: uniform.group,
            storage_group: scene_binding.group,
            uniform_buffers,
            binding_sets,
        }) {
            previous.destroy(device)?;
        }
        self.motion_pipeline = None;
        Ok(())
    }

    /// Configure the optional motion-vector prepass pass.
    pub fn set_motion_vector_pass(&mut self, pass: Option<PassId>) {
        if self.motion_pass != pass {
            self.reset_temporal_history();
        }
        self.motion_pass = pass;
    }

    /// Configure the fullscreen temporal AA shader pair.
    #[allow(clippy::too_many_arguments)]
    pub fn set_taa_shader(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
    ) -> Result<(), SceneRendererError> {
        let error = SceneRendererError::Taa;
        if vertex.stage != ShaderStageKind::Vertex || fragment.stage != ShaderStageKind::Fragment {
            return Err(error(
                "TAA shader pair must contain vertex and fragment stages".to_string(),
            ));
        }
        let merged = ShaderLayoutArtifact::merge(&[&vertex.layout, &fragment.layout])?;
        let stages = merged.push_constant_stages(0, TAA_PUSH_BYTES);
        if stages.is_empty() {
            return Err(error(format!(
                "TAA shader push constants must cover {TAA_PUSH_BYTES} bytes"
            )));
        }
        let push_bytes = merged
            .push_constants
            .iter()
            .filter(|range| range.offset == 0)
            .map(|range| range.size)
            .max()
            .unwrap_or(TAA_PUSH_BYTES)
            .max(TAA_PUSH_BYTES);
        if merged.bindings.len() != 6 {
            return Err(error(format!(
                "TAA shader must declare exactly six bindings, found {}",
                merged.bindings.len()
            )));
        }
        let sources = [
            (TAA_SCENE_TEXTURE_BINDING, TAA_SCENE_SAMPLER_BINDING),
            (TAA_MOTION_TEXTURE_BINDING, TAA_MOTION_SAMPLER_BINDING),
            (TAA_HISTORY_TEXTURE_BINDING, TAA_HISTORY_SAMPLER_BINDING),
        ];
        let mut textures = [(0u32, 0u32); 3];
        let mut samplers = [(0u32, 0u32); 3];
        for (index, (texture_name, sampler_name)) in sources.iter().enumerate() {
            let texture = merged
                .bindings
                .iter()
                .find(|binding| binding.name == *texture_name)
                .ok_or_else(|| {
                    error(format!(
                        "TAA shader is missing texture binding '{texture_name}'"
                    ))
                })?;
            let sampler = merged
                .bindings
                .iter()
                .find(|binding| binding.name == *sampler_name)
                .ok_or_else(|| {
                    error(format!(
                        "TAA shader is missing sampler binding '{sampler_name}'"
                    ))
                })?;
            if texture.kind != BindingKindArtifact::SampledTexture
                || texture.count != 1
                || texture.dynamic_offset
            {
                return Err(error(format!(
                    "TAA texture binding '{}' must be a single sampled texture",
                    texture.name
                )));
            }
            if sampler.kind != BindingKindArtifact::Sampler
                || sampler.count != 1
                || sampler.dynamic_offset
            {
                return Err(error(format!(
                    "TAA sampler binding '{}' must be a single sampler",
                    sampler.name
                )));
            }
            textures[index] = (texture.group, texture.binding);
            samplers[index] = (sampler.group, sampler.binding);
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
        let filters = [
            resonate_rhi::FilterMode::Linear,
            resonate_rhi::FilterMode::Nearest,
            resonate_rhi::FilterMode::Linear,
        ];
        let mut sampler_handles = Vec::with_capacity(3);
        let mut slots = Vec::with_capacity(TAA_SLOTS);
        let created = (|| -> Result<(), RhiError> {
            for filter in filters {
                let sampler = device.create_sampler(SamplerDesc {
                    mag_filter: filter,
                    min_filter: filter,
                    mipmap_filter: resonate_rhi::FilterMode::Nearest,
                    address_u: resonate_rhi::AddressMode::ClampToEdge,
                    address_v: resonate_rhi::AddressMode::ClampToEdge,
                    address_w: resonate_rhi::AddressMode::ClampToEdge,
                    ..SamplerDesc::default()
                })?;
                sampler_handles.push(sampler);
            }
            for _ in 0..TAA_SLOTS {
                let set = device.create_binding_set(binding_layout)?;
                slots.push(TripleSourceBindingSlot { set });
            }
            Ok(())
        })();
        if let Err(cause) = created {
            for slot in slots {
                let _ = device.destroy_binding_set(slot.set);
            }
            for sampler in sampler_handles {
                let _ = device.destroy_sampler(sampler);
            }
            return Err(cause.into());
        }
        let sampler_handles: [SamplerHandle; 3] = sampler_handles
            .try_into()
            .expect("created three TAA samplers");
        if let Some(previous) = self.taa_shader.replace(TripleSourceShaderState {
            vertex_module,
            fragment_module,
            pipeline_layout,
            binding_layout,
            textures,
            samplers,
            sampler_handles,
            push_stages: stages,
            push_bytes,
            slots,
        }) {
            previous.destroy(device)?;
        }
        for view in [
            self.taa_scene_view.take(),
            self.taa_motion_view.take(),
            self.taa_history_view.take(),
        ]
        .into_iter()
        .flatten()
        {
            device.destroy_texture_view(view)?;
        }
        self.taa_scene_texture = None;
        self.taa_motion_texture = None;
        self.taa_history_texture = None;
        self.taa_pipeline = None;
        self.reset_temporal_history();
        Ok(())
    }

    /// Configure the optional temporal AA pass. Toggling the pass invalidates
    /// the temporal history so the next recorded frame starts from the current
    /// image instead of blending with a disabled interval.
    pub fn set_taa_pass(&mut self, pass: Option<PassId>) {
        if self.taa_pass != pass {
            self.reset_temporal_history();
        }
        self.taa_pass = pass;
    }

    fn reset_temporal_history(&mut self) {
        self.history_reset_requested = true;
        self.last_taa_frame = None;
        self.last_taa_extent = None;
    }

    /// Point the TAA pass at its graph resources: current HDR scene color,
    /// motion vectors, and the external persistent history texture.
    pub fn set_taa_resources(
        &mut self,
        scene_color: Option<ResourceId>,
        motion_vectors: Option<ResourceId>,
        history: Option<ResourceId>,
    ) {
        if self.taa_scene_resource != scene_color
            || self.taa_motion_resource != motion_vectors
            || self.taa_history_resource != history
        {
            self.reset_temporal_history();
        }
        self.taa_scene_resource = scene_color;
        self.taa_motion_resource = motion_vectors;
        self.taa_history_resource = history;
    }

    /// Release TAA sampled views and descriptor sets before graph targets are
    /// rebuilt or destroyed. Call only after in-flight frames have drained;
    /// the next recorded TAA pass lazily recreates the binding sets.
    pub fn release_taa_sources(&mut self, device: &Device) -> Result<(), RhiError> {
        if let Some(shader) = self.taa_shader.as_mut() {
            shader.release_sets(device)?;
        }
        for view in [
            self.taa_scene_view.take(),
            self.taa_motion_view.take(),
            self.taa_history_view.take(),
        ]
        .into_iter()
        .flatten()
        {
            device.destroy_texture_view(view)?;
        }
        self.taa_scene_texture = None;
        self.taa_motion_texture = None;
        self.taa_history_texture = None;
        self.taa_pipeline = None;
        self.reset_temporal_history();
        Ok(())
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
            sampler_filter: resonate_rhi::FilterMode::Linear,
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
            false,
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
            sampler_filter: resonate_rhi::FilterMode::Linear,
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
            sampler_filter: resonate_rhi::FilterMode::Linear,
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
        // The source is sampled with a clamped sampler so the fullscreen
        // triangle maps it without bleeding at the target edges.
        let sampler_handle = device.create_sampler(SamplerDesc {
            mag_filter: spec.sampler_filter,
            min_filter: spec.sampler_filter,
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

    /// Configure the fullscreen pass with two sampled sources used by the SSAO
    /// blur. Each source has its own sampler filter; the layout must declare
    /// exactly the two sampled textures and two samplers named in the spec.
    fn create_dual_source_shader_state(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
        spec: &DualSourcePassSpec,
        slot_count: usize,
    ) -> Result<DualSourceShaderState, SceneRendererError> {
        let error = spec.error;
        let label = spec.label;
        if vertex.stage != ShaderStageKind::Vertex || fragment.stage != ShaderStageKind::Fragment {
            return Err(error(format!(
                "{label} shader pair must contain vertex and fragment stages"
            )));
        }
        let merged = ShaderLayoutArtifact::merge(&[&vertex.layout, &fragment.layout])?;
        let stages = merged.push_constant_stages(0, spec.push_bytes);
        if stages.is_empty() {
            return Err(error(format!(
                "{label} shader push constants must cover {} bytes",
                spec.push_bytes
            )));
        }
        let push_bytes = merged
            .push_constants
            .iter()
            .filter(|range| range.offset == 0)
            .map(|range| range.size)
            .max()
            .unwrap_or(spec.push_bytes)
            .max(spec.push_bytes);
        if merged.bindings.len() != 4 {
            return Err(error(format!(
                "{label} shader must declare exactly four bindings, found {}",
                merged.bindings.len()
            )));
        }
        let mut textures = [(0u32, 0u32); 2];
        let mut samplers = [(0u32, 0u32); 2];
        for (index, (texture_name, sampler_name)) in spec.sources.iter().enumerate() {
            let texture = merged
                .bindings
                .iter()
                .find(|binding| binding.name == *texture_name)
                .ok_or_else(|| {
                    error(format!(
                        "{label} shader is missing texture binding '{texture_name}'"
                    ))
                })?;
            let sampler = merged
                .bindings
                .iter()
                .find(|binding| binding.name == *sampler_name)
                .ok_or_else(|| {
                    error(format!(
                        "{label} shader is missing sampler binding '{sampler_name}'"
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
            textures[index] = (texture.group, texture.binding);
            samplers[index] = (sampler.group, sampler.binding);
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
        let mut sampler_handles = Vec::with_capacity(2);
        for filter in spec.filters.iter() {
            match device.create_sampler(SamplerDesc {
                mag_filter: *filter,
                min_filter: *filter,
                mipmap_filter: resonate_rhi::FilterMode::Nearest,
                address_u: resonate_rhi::AddressMode::ClampToEdge,
                address_v: resonate_rhi::AddressMode::ClampToEdge,
                address_w: resonate_rhi::AddressMode::ClampToEdge,
                ..SamplerDesc::default()
            }) {
                Ok(sampler) => sampler_handles.push(sampler),
                Err(cause) => {
                    for sampler in sampler_handles {
                        let _ = device.destroy_sampler(sampler);
                    }
                    return Err(cause.into());
                }
            }
        }
        let sampler_handles = [sampler_handles[0], sampler_handles[1]];
        let mut slots = Vec::with_capacity(slot_count);
        for _ in 0..slot_count {
            match device.create_binding_set(binding_layout) {
                Ok(set) => slots.push(DualSourceBindingSlot { set }),
                Err(cause) => {
                    for slot in slots {
                        let _ = device.destroy_binding_set(slot.set);
                    }
                    for sampler in sampler_handles {
                        let _ = device.destroy_sampler(sampler);
                    }
                    return Err(cause.into());
                }
            }
        }
        Ok(DualSourceShaderState {
            vertex_module,
            fragment_module,
            pipeline_layout,
            textures,
            samplers,
            sampler_handles,
            push_stages: stages,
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
        let resources = sky_static_resources(&mut self.textures, self.atmosphere, device)?;
        let packed = PackedMaterialParameters {
            data: vec![0u8; params_block.size_bytes as usize],
            resources: sky_parameter_resources(&params_block),
        };
        let mut params_slots = Vec::with_capacity(SKY_SLOTS);
        for _ in 0..SKY_SLOTS {
            match GpuMaterial::create(
                device,
                binding_layout,
                &merged,
                &params_block,
                &packed,
                |binding| resolve_sky_resource(binding, &resources),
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
        // The cloud shadow strength and region live in the frame-view block, so
        // an override applied after the cloud pass was configured must refresh
        // them before the next recorded frame.
        if self.cloud_shadow_shader.is_some() {
            self.frame_view.set_cloud_shadows(
                true,
                parameters.cloud_shadow_strength,
                parameters.cloud_shadow_region,
            );
        }
    }

    /// Current procedural-sky tunables.
    pub fn sky_parameters(&self) -> SkyParameters {
        self.sky_parameters
    }

    /// Upload the atmosphere LUTs and rebind every sky-family shader that
    /// declares the `skyViewLut`/`skyViewSampler` fields.
    ///
    /// Call before the first recorded frame: replacing the textures rewrites
    /// the parameter descriptor sets, which the RHI rejects while recorded work
    /// still references them. Cooked shaders that predate the fields simply
    /// keep their analytic sky path.
    pub fn set_atmosphere_luts(
        &mut self,
        device: &Device,
        queue: QueueHandle,
        transmittance: &RawTexture,
        sky_view: &RawTexture,
    ) -> Result<(), SceneRendererError> {
        self.textures.upload(
            device,
            queue,
            ATMOSPHERE_TRANSMITTANCE_ASSET_ID,
            transmittance,
        )?;
        self.textures
            .upload(device, queue, ATMOSPHERE_SKY_VIEW_ASSET_ID, sky_view)?;
        let linear_sampler = self.textures.sampler(
            device,
            SamplerDesc {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: FilterMode::Linear,
                address_u: AddressMode::ClampToEdge,
                address_v: AddressMode::ClampToEdge,
                address_w: AddressMode::ClampToEdge,
                ..Default::default()
            },
        )?;
        let sky_view_view = self
            .textures
            .texture(ATMOSPHERE_SKY_VIEW_ASSET_ID)
            .ok_or_else(|| {
                SceneRendererError::Sky("atmosphere sky-view texture is missing".to_string())
            })?
            .view;
        let transmittance_view = self
            .textures
            .texture(ATMOSPHERE_TRANSMITTANCE_ASSET_ID)
            .ok_or_else(|| {
                SceneRendererError::Sky("atmosphere transmittance texture is missing".to_string())
            })?
            .view;
        self.atmosphere = Some(SkyAtmosphereBinding {
            transmittance_view,
            sky_view_view,
            linear_sampler,
        });
        for state in [self.sky_shader.as_ref(), self.cloud_shadow_shader.as_ref()]
            .into_iter()
            .flatten()
        {
            state.update_resource(
                device,
                "transmittanceLut",
                BindingResource::TextureView(transmittance_view),
            )?;
            state.update_resource(
                device,
                "skyViewLut",
                BindingResource::TextureView(sky_view_view),
            )?;
            state.update_resource(
                device,
                "transmittanceSampler",
                BindingResource::Sampler(linear_sampler),
            )?;
            state.update_resource(
                device,
                "skyViewSampler",
                BindingResource::Sampler(linear_sampler),
            )?;
        }
        Ok(())
    }

    /// Replace the baked sky-view LUT and rebind it in the sky-family shaders.
    ///
    /// The static transmittance LUT is left untouched. The previous sky-view
    /// texture is released and the parameter descriptor sets are rewritten, so
    /// the caller must drain recorded and in-flight frames that reference them
    /// (for example through `RenderFrameLoop::finish_pending_frames`) before
    /// calling. Requires [`Self::set_atmosphere_luts`] to have run first.
    pub fn update_atmosphere_sky_view(
        &mut self,
        device: &Device,
        queue: QueueHandle,
        sky_view: &RawTexture,
    ) -> Result<(), SceneRendererError> {
        if self.atmosphere.is_none() {
            return Err(SceneRendererError::Sky(
                "atmosphere LUTs are not initialized".to_string(),
            ));
        }
        let previous =
            self.textures
                .upload_deferred(device, queue, ATMOSPHERE_SKY_VIEW_ASSET_ID, sky_view)?;
        let sky_view_view = self
            .textures
            .texture(ATMOSPHERE_SKY_VIEW_ASSET_ID)
            .ok_or_else(|| {
                SceneRendererError::Sky("atmosphere sky-view texture is missing".to_string())
            })?
            .view;
        if let Some(binding) = self.atmosphere.as_mut() {
            binding.sky_view_view = sky_view_view;
        }
        let update_result = (|| -> Result<(), RhiError> {
            for state in [self.sky_shader.as_ref(), self.cloud_shadow_shader.as_ref()]
                .into_iter()
                .flatten()
            {
                state.update_resource(
                    device,
                    "skyViewLut",
                    BindingResource::TextureView(sky_view_view),
                )?;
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

    /// GPU views of the uploaded atmosphere LUTs, if any.
    pub fn atmosphere_binding(&self) -> Option<SkyAtmosphereBinding> {
        self.atmosphere
    }

    /// Configure the fullscreen cloud shadow map shader.
    ///
    /// The shader must declare the same `frameView` and `skyParams` blocks as
    /// the sky shader, and the forward shader must expose the cloud shadow
    /// binding pair. The renderer creates and owns the 128x128 R8Unorm map that
    /// this pass writes; the preview binds it as the external graph resource.
    pub fn set_cloud_shadow_shader(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
    ) -> Result<(), SceneRendererError> {
        let error = SceneRendererError::CloudShadow;
        if self.scene_bindings.cloud.is_none() {
            return Err(error(format!(
                "forward shader does not declare the '{}'/'{}' cloud shadow bindings",
                self.binding_names.cloud_shadow_map, self.binding_names.cloud_shadow_sampler
            )));
        }
        if vertex.stage != ShaderStageKind::Vertex || fragment.stage != ShaderStageKind::Fragment {
            return Err(error(
                "cloud shadow shader pair must contain vertex and fragment stages".to_string(),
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
                    "cloud shadow shader is missing the '{SCENE_FRAME_VIEW_BLOCK}' frame-view block"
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
                    "cloud shadow shader is missing the '{SKY_PARAMS_BLOCK}' parameter block"
                ))
            })?;
        if merged
            .parameter_block_uniform_binding(&params_block)
            .is_none()
        {
            return Err(error(format!(
                "cloud shadow parameter block '{SKY_PARAMS_BLOCK}' has no reflected uniform binding"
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
        let resources = sky_static_resources(&mut self.textures, self.atmosphere, device)?;
        let packed = PackedMaterialParameters {
            data: vec![0u8; params_block.size_bytes as usize],
            resources: sky_parameter_resources(&params_block),
        };
        let mut params_slots = Vec::with_capacity(SKY_SLOTS);
        for _ in 0..SKY_SLOTS {
            match GpuMaterial::create(
                device,
                binding_layout,
                &merged,
                &params_block,
                &packed,
                |binding| resolve_sky_resource(binding, &resources),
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
        let texture = match device.create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: super::FORWARD_CLOUD_SHADOW_SIZE,
            height: super::FORWARD_CLOUD_SHADOW_SIZE,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::R8Unorm,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        }) {
            Ok(texture) => texture,
            Err(cause) => {
                for slot in params_slots {
                    let _ = slot.destroy(device);
                }
                let _ = frame_view.destroy(device);
                return Err(cause.into());
            }
        };
        if let Err(cause) = self.pass_buffers.set_cloud_shadow_texture(device, texture) {
            let _ = device.destroy_texture(texture);
            for slot in params_slots {
                let _ = slot.destroy(device);
            }
            let _ = frame_view.destroy(device);
            return Err(cause.into());
        }
        let state = SkyShaderState {
            vertex_module,
            fragment_module,
            pipeline_layout,
            frame_view,
            params_block,
            params_slots,
        };
        if let Some(previous) = self.cloud_shadow_shader.replace(state) {
            previous.destroy(device)?;
        }
        if let Some(previous) = self.cloud_shadow_texture.replace(texture) {
            device.destroy_texture(previous)?;
        }
        self.frame_view.set_cloud_shadows(
            true,
            self.sky_parameters.cloud_shadow_strength,
            self.sky_parameters.cloud_shadow_region,
        );
        self.cloud_shadow_pipeline = None;
        Ok(())
    }

    /// Configure the optional cloud shadow map pass.
    pub fn set_cloud_shadow_pass(&mut self, pass: Option<PassId>) {
        self.cloud_shadow_pass = pass;
    }

    /// Texture handle of the renderer-owned cloud shadow map.
    pub fn cloud_shadow_texture(&self) -> Option<TextureHandle> {
        self.cloud_shadow_texture
    }

    /// Override the volumetric cloud tunables.
    pub fn set_cloud_parameters(&mut self, parameters: CloudParameters) {
        self.cloud_parameters = parameters.normalized();
        if self.cloud_shadow_volumetric_shader.is_some() {
            self.frame_view.set_cloud_shadows(
                true,
                self.cloud_parameters.shadow_strength,
                self.cloud_parameters.shadow_region,
            );
            self.frame_view
                .set_cloud_occlusion(self.cloud_parameters.ambient_occlusion);
        }
    }

    /// Current volumetric cloud tunables.
    pub fn cloud_parameters(&self) -> CloudParameters {
        self.cloud_parameters
    }

    /// Request a temporal history reset on the next cloud march frame.
    pub fn request_cloud_history_reset(&mut self) {
        self.cloud_history_reset_requested = true;
        self.last_cloud_frame = None;
        self.last_cloud_extent = None;
    }

    fn create_cloud_pass_state(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
        static_resources: &CloudStaticResources,
    ) -> Result<CloudPassState, SceneRendererError> {
        let error = SceneRendererError::Cloud;
        if vertex.stage != ShaderStageKind::Vertex || fragment.stage != ShaderStageKind::Fragment {
            return Err(error(
                "volumetric cloud shader pair must contain vertex and fragment stages".to_string(),
            ));
        }
        let merged = ShaderLayoutArtifact::merge(&[&vertex.layout, &fragment.layout])?;
        let params_block = merged
            .parameter_blocks
            .iter()
            .find(|block| block.name == CLOUD_PARAMS_BLOCK)
            .cloned()
            .ok_or_else(|| {
                error(format!(
                    "volumetric cloud shader is missing the '{CLOUD_PARAMS_BLOCK}' parameter block"
                ))
            })?;
        if merged
            .parameter_block_uniform_binding(&params_block)
            .is_none()
        {
            return Err(error(format!(
                "volumetric cloud parameter block '{CLOUD_PARAMS_BLOCK}' has no reflected uniform binding"
            )));
        }
        validate_cloud_parameter_block(&params_block)?;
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
        let mut resources = Vec::new();
        let mut dynamic_bindings = Vec::new();
        for field in &params_block.fields {
            let (Some(kind), Some(binding)) = (field.kind, field.binding) else {
                continue;
            };
            match kind {
                BindingKindArtifact::SampledTexture => {
                    if matches!(
                        field.name.as_str(),
                        "sceneDepth" | "cloudHistory" | "cloudSource"
                    ) {
                        dynamic_bindings.push((field.name.clone(), binding));
                    }
                    resources.push(MaterialResourceBinding {
                        name: field.name.clone(),
                        binding,
                        kind,
                        resource: MaterialResourceValue::Resource(field.name.clone()),
                    });
                }
                BindingKindArtifact::Sampler => {
                    resources.push(MaterialResourceBinding {
                        name: field.name.clone(),
                        binding,
                        kind,
                        resource: MaterialResourceValue::Sampler(MaterialSampler::default()),
                    });
                }
                _ => {}
            }
        }
        let packed = PackedMaterialParameters {
            data: vec![0u8; params_block.size_bytes as usize],
            resources,
        };
        let mut slots = Vec::with_capacity(CLOUD_SLOTS);
        for _ in 0..CLOUD_SLOTS {
            match GpuMaterial::create(
                device,
                binding_layout,
                &merged,
                &params_block,
                &packed,
                |binding| resolve_cloud_resource(binding, static_resources),
            ) {
                Ok(slot) => slots.push(slot),
                Err(cause) => {
                    for slot in slots {
                        let _ = slot.destroy(device);
                    }
                    return Err(SceneRendererError::MaterialGpu(cause));
                }
            }
        }
        Ok(CloudPassState {
            vertex_module,
            fragment_module,
            pipeline_layout,
            params_block,
            slots,
            dynamic_bindings,
        })
    }

    /// Configure the volumetric cloud passes from the shared fullscreen vertex
    /// shader plus the march, composite and shadow fragment shaders.
    ///
    /// The renderer uploads the deterministic noise atlases and scattering LUT
    /// into its texture cache, creates the sampler pair and the 128x128 cloud
    /// shadow target, and replaces any previously configured cloud states.
    pub fn set_volumetric_cloud_shaders(
        &mut self,
        device: &Device,
        queue: QueueHandle,
        vertex: CookedShader,
        march: CookedShader,
        composite: CookedShader,
        shadow: CookedShader,
    ) -> Result<(), SceneRendererError> {
        let error = SceneRendererError::Cloud;
        if self.scene_bindings.cloud.is_none() {
            return Err(error(format!(
                "forward shader does not declare the '{}'/'{}' cloud shadow bindings",
                self.binding_names.cloud_shadow_map, self.binding_names.cloud_shadow_sampler
            )));
        }
        self.textures.upload(
            device,
            queue,
            CLOUD_SHAPE_NOISE_ASSET_ID,
            shape_noise_texture(),
        )?;
        self.textures.upload(
            device,
            queue,
            CLOUD_DETAIL_NOISE_ASSET_ID,
            detail_noise_texture(),
        )?;
        self.textures
            .upload(device, queue, CLOUD_WEATHER_ASSET_ID, weather_texture())?;
        self.textures.upload(
            device,
            queue,
            CLOUD_SCATTER_LUT_ASSET_ID,
            scatter_lut_texture(),
        )?;
        let linear_sampler = self.textures.sampler(
            device,
            SamplerDesc {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: FilterMode::Linear,
                address_u: AddressMode::ClampToEdge,
                address_v: AddressMode::ClampToEdge,
                address_w: AddressMode::ClampToEdge,
                ..Default::default()
            },
        )?;
        let nearest_sampler = self.textures.sampler(
            device,
            SamplerDesc {
                mag_filter: FilterMode::Nearest,
                min_filter: FilterMode::Nearest,
                mipmap_filter: FilterMode::Nearest,
                address_u: AddressMode::ClampToEdge,
                address_v: AddressMode::ClampToEdge,
                address_w: AddressMode::ClampToEdge,
                ..Default::default()
            },
        )?;
        let shape_view = self
            .textures
            .texture(CLOUD_SHAPE_NOISE_ASSET_ID)
            .ok_or_else(|| error("shape noise texture is missing after upload".to_string()))?
            .view;
        let detail_view = self
            .textures
            .texture(CLOUD_DETAIL_NOISE_ASSET_ID)
            .ok_or_else(|| error("detail noise texture is missing after upload".to_string()))?
            .view;
        let weather_view = self
            .textures
            .texture(CLOUD_WEATHER_ASSET_ID)
            .ok_or_else(|| error("weather texture is missing after upload".to_string()))?
            .view;
        let scatter_view = self
            .textures
            .texture(CLOUD_SCATTER_LUT_ASSET_ID)
            .ok_or_else(|| error("scattering LUT is missing after upload".to_string()))?
            .view;
        let placeholder_view = self
            .textures
            .texture(PLACEHOLDER_WHITE_ASSET_ID)
            .ok_or_else(|| error("placeholder texture is missing".to_string()))?
            .view;
        let static_resources = CloudStaticResources {
            shape_view,
            detail_view,
            weather_view,
            scatter_view,
            placeholder_view,
            linear_sampler,
            nearest_sampler,
        };
        let march_state =
            self.create_cloud_pass_state(device, vertex.clone(), march, &static_resources)?;
        let composite_state = match self.create_cloud_pass_state(
            device,
            vertex.clone(),
            composite,
            &static_resources,
        ) {
            Ok(state) => state,
            Err(cause) => {
                let _ = march_state.destroy(device);
                return Err(cause);
            }
        };
        let shadow_state =
            match self.create_cloud_pass_state(device, vertex, shadow, &static_resources) {
                Ok(state) => state,
                Err(cause) => {
                    let _ = march_state.destroy(device);
                    let _ = composite_state.destroy(device);
                    return Err(cause);
                }
            };
        let texture = match device.create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: super::FORWARD_CLOUD_SHADOW_SIZE,
            height: super::FORWARD_CLOUD_SHADOW_SIZE,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::R8Unorm,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        }) {
            Ok(texture) => texture,
            Err(cause) => {
                let _ = march_state.destroy(device);
                let _ = composite_state.destroy(device);
                let _ = shadow_state.destroy(device);
                return Err(cause.into());
            }
        };
        if let Err(cause) = self.pass_buffers.set_cloud_shadow_texture(device, texture) {
            let _ = device.destroy_texture(texture);
            let _ = march_state.destroy(device);
            let _ = composite_state.destroy(device);
            let _ = shadow_state.destroy(device);
            return Err(cause.into());
        }
        self.cloud_placeholder_view = Some(placeholder_view);
        if let Some(previous) = self.cloud_march_shader.replace(march_state) {
            previous.destroy(device)?;
        }
        if let Some(previous) = self.cloud_composite_shader.replace(composite_state) {
            previous.destroy(device)?;
        }
        if let Some(previous) = self.cloud_shadow_volumetric_shader.replace(shadow_state) {
            previous.destroy(device)?;
        }
        if let Some(previous) = self.cloud_shadow_shader.take() {
            previous.destroy(device)?;
        }
        if let Some(previous) = self.cloud_shadow_texture.replace(texture) {
            device.destroy_texture(previous)?;
        }
        self.frame_view.set_cloud_shadows(
            true,
            self.cloud_parameters.shadow_strength,
            self.cloud_parameters.shadow_region,
        );
        self.frame_view
            .set_cloud_occlusion(self.cloud_parameters.ambient_occlusion);
        self.cloud_march_pipeline = None;
        self.cloud_composite_pipeline = None;
        self.cloud_shadow_volumetric_pipeline = None;
        self.cloud_shadow_pipeline = None;
        self.request_cloud_history_reset();
        Ok(())
    }

    /// Register the graph resources used by the volumetric cloud passes.
    pub fn set_volumetric_cloud_resources(
        &mut self,
        march_pass: Option<PassId>,
        composite_pass: Option<PassId>,
        depth: Option<ResourceId>,
        history: Option<ResourceId>,
        output: Option<ResourceId>,
    ) {
        if self.cloud_march_pass != march_pass
            || self.cloud_composite_pass != composite_pass
            || self.cloud_depth_resource != depth
            || self.cloud_history_resource != history
            || self.cloud_output_resource != output
        {
            self.request_cloud_history_reset();
        }
        self.cloud_march_pass = march_pass;
        self.cloud_composite_pass = composite_pass;
        self.cloud_depth_resource = depth;
        self.cloud_history_resource = history;
        self.cloud_output_resource = output;
        self.cloud_depth_texture = None;
        self.cloud_history_texture = None;
        self.cloud_output_texture = None;
    }

    /// Release the sampled views bound into the cloud descriptor sets before
    /// external targets are rebuilt. The next recorded cloud pass recreates
    /// them lazily.
    ///
    /// The descriptor sets are rebound to the placeholder view first: the RHI
    /// rejects destroying a texture view that a binding set still references.
    pub fn release_cloud_sources(&mut self, device: &Device) -> Result<(), RhiError> {
        if let Some(placeholder) = self.cloud_placeholder_view {
            if self.cloud_depth_view.is_some() {
                if let Some(state) = self.cloud_march_shader.as_ref() {
                    state.update_dynamic_texture(device, "sceneDepth", placeholder)?;
                }
                if let Some(state) = self.cloud_composite_shader.as_ref() {
                    state.update_dynamic_texture(device, "sceneDepth", placeholder)?;
                }
            }
            if self.cloud_history_view.is_some()
                && let Some(state) = self.cloud_march_shader.as_ref()
            {
                state.update_dynamic_texture(device, "cloudHistory", placeholder)?;
            }
            if self.cloud_output_view.is_some()
                && let Some(state) = self.cloud_composite_shader.as_ref()
            {
                state.update_dynamic_texture(device, "cloudSource", placeholder)?;
            }
        }
        for view in [
            self.cloud_depth_view.take(),
            self.cloud_history_view.take(),
            self.cloud_output_view.take(),
        ]
        .into_iter()
        .flatten()
        {
            device.destroy_texture_view(view)?;
        }
        self.cloud_depth_texture = None;
        self.cloud_history_texture = None;
        self.cloud_output_texture = None;
        self.request_cloud_history_reset();
        Ok(())
    }

    /// Configure the SSAO generation shader.
    ///
    /// The shader pair must declare the forward shader's optional
    /// `ssaoMap`/`ssaoSampler` pair and a single sampled depth texture. It reads
    /// the prepass depth and writes a half-resolution AO factor. The generation
    /// shader owns no texture; the depth and AO targets are transient graph
    /// resources supplied through [`Self::set_ssao_resources`].
    pub fn set_ssao_shader(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
    ) -> Result<(), SceneRendererError> {
        if self.scene_bindings.ssao.is_none() {
            return Err(SceneRendererError::Ssao(format!(
                "forward shader does not declare the '{}'/'{}' SSAO bindings",
                self.binding_names.ssao_map, self.binding_names.ssao_sampler
            )));
        }
        let spec = FullscreenPassSpec {
            label: "ssao",
            texture_binding: SSAO_DEPTH_TEXTURE_BINDING,
            sampler_binding: SSAO_DEPTH_SAMPLER_BINDING,
            push_bytes: Some(super::FORWARD_SSAO_PUSH_BYTES),
            sampler_filter: resonate_rhi::FilterMode::Nearest,
            error: SceneRendererError::Ssao,
        };
        let state =
            self.create_fullscreen_shader_state(device, vertex, fragment, &spec, SSAO_SLOTS)?;
        if let Some(previous) = self.ssao_shader.replace(state) {
            previous.destroy(device)?;
        }
        self.ssao_pipeline = None;
        self.refresh_ssao_frame_view();
        Ok(())
    }

    /// Configure the depth-aware SSAO blur shader.
    ///
    /// The shader must declare the raw AO source (`ssaoSource`) and the depth
    /// source (`ssaoDepth`). It writes the blurred half-resolution target the
    /// forward pass samples.
    pub fn set_ssao_blur_shader(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        fragment: CookedShader,
    ) -> Result<(), SceneRendererError> {
        if self.scene_bindings.ssao.is_none() {
            return Err(SceneRendererError::Ssao(format!(
                "forward shader does not declare the '{}'/'{}' SSAO bindings",
                self.binding_names.ssao_map, self.binding_names.ssao_sampler
            )));
        }
        let spec = DualSourcePassSpec {
            label: "ssao blur",
            sources: [
                (SSAO_DEPTH_TEXTURE_BINDING, SSAO_DEPTH_SAMPLER_BINDING),
                (
                    SSAO_BLUR_SOURCE_TEXTURE_BINDING,
                    SSAO_BLUR_SOURCE_SAMPLER_BINDING,
                ),
            ],
            filters: [
                resonate_rhi::FilterMode::Nearest,
                resonate_rhi::FilterMode::Linear,
            ],
            push_bytes: super::FORWARD_SSAO_BLUR_PUSH_BYTES,
            error: SceneRendererError::Ssao,
        };
        let state =
            self.create_dual_source_shader_state(device, vertex, fragment, &spec, SSAO_SLOTS)?;
        if let Some(previous) = self.ssao_blur_shader.replace(state) {
            previous.destroy(device)?;
        }
        self.ssao_blur_pipeline = None;
        self.refresh_ssao_frame_view();
        Ok(())
    }

    /// Register the transient graph resources the SSAO passes read and write.
    /// Ids come from [`crate::pipeline::ForwardPipeline`] accessors.
    pub fn set_ssao_resources(
        &mut self,
        depth: Option<ResourceId>,
        raw: Option<ResourceId>,
        blurred: Option<ResourceId>,
    ) {
        self.ssao_depth_resource = depth;
        self.ssao_raw_resource = raw;
        self.ssao_resource = blurred;
        self.ssao_depth_texture = None;
        self.ssao_raw_texture = None;
        self.ssao_bound_texture = None;
    }

    /// Configure the optional SSAO generation pass.
    pub fn set_ssao_pass(&mut self, pass: Option<PassId>) {
        self.ssao_pass = pass;
    }

    /// Configure the optional SSAO blur pass.
    pub fn set_ssao_blur_pass(&mut self, pass: Option<PassId>) {
        self.ssao_blur_pass = pass;
    }

    /// Override the SSAO tunables. The frame-view flag stays disabled until
    /// both SSAO shader stages are configured.
    pub fn set_ssao_parameters(&mut self, parameters: SsaoParameters) {
        self.ssao_parameters = SsaoParameters {
            radius: if parameters.radius.is_finite() {
                parameters.radius.clamp(0.01, 8.0)
            } else {
                SsaoParameters::default().radius
            },
            bias: if parameters.bias.is_finite() {
                parameters.bias.clamp(0.0, 1.0)
            } else {
                SsaoParameters::default().bias
            },
            intensity: if parameters.intensity.is_finite() {
                parameters.intensity.clamp(0.0, 4.0)
            } else {
                SsaoParameters::default().intensity
            },
            blur_depth_threshold: if parameters.blur_depth_threshold.is_finite() {
                parameters.blur_depth_threshold.clamp(0.001, 10.0)
            } else {
                SsaoParameters::default().blur_depth_threshold
            },
        };
        self.refresh_ssao_frame_view();
    }

    /// Current SSAO tunables.
    pub fn ssao_parameters(&self) -> SsaoParameters {
        self.ssao_parameters
    }

    /// Configure the optional point-light shadow pass. The atlas is a
    /// transient resource owned by the render graph.
    pub fn set_point_shadow_pass(&mut self, pass: Option<PassId>) {
        self.point_shadow_pass = pass;
        self.rebuild_draw_plan();
    }

    /// Point the point-light shadow pass at its transient atlas resource.
    pub fn set_point_shadow_resource(&mut self, resource: Option<ResourceId>) {
        self.point_shadow_resource = resource;
    }

    /// Override the point-light shadow tunables. The settings are clamped to
    /// 1..=4 lights with a 128 or 256 texel face.
    pub fn set_point_shadow_settings(&mut self, settings: PointShadowSettings) {
        self.point_shadow_settings = settings.normalized();
        self.rebuild_draw_plan();
    }

    /// Current point-light shadow tunables.
    pub fn point_shadow_settings(&self) -> PointShadowSettings {
        self.point_shadow_settings
    }

    /// Configure the six HDR bloom stages from the shared fullscreen vertex
    /// shader plus one fragment shader per stage kind.
    ///
    /// The prefilter and downsample stages sample one texture pair; the two
    /// upsample stages and the composite sample a coarse and a fine pair.
    #[allow(clippy::too_many_arguments)]
    pub fn set_bloom_shaders(
        &mut self,
        device: &Device,
        vertex: CookedShader,
        up_vertex: CookedShader,
        prefilter: CookedShader,
        down: CookedShader,
        up: CookedShader,
        composite: CookedShader,
    ) -> Result<(), SceneRendererError> {
        let single = FullscreenPassSpec {
            label: "bloom",
            texture_binding: super::BLOOM_SOURCE_TEXTURE_BINDING,
            sampler_binding: super::BLOOM_SOURCE_SAMPLER_BINDING,
            push_bytes: Some(super::FORWARD_BLOOM_PUSH_BYTES),
            sampler_filter: resonate_rhi::FilterMode::Linear,
            error: SceneRendererError::Bloom,
        };
        let prefilter_state = self.create_fullscreen_shader_state(
            device,
            vertex.clone(),
            prefilter,
            &single,
            SSAO_SLOTS,
        )?;
        let down0_state = self.create_fullscreen_shader_state(
            device,
            vertex.clone(),
            down.clone(),
            &single,
            SSAO_SLOTS,
        )?;
        let down1_state =
            self.create_fullscreen_shader_state(device, vertex.clone(), down, &single, SSAO_SLOTS)?;
        let dual = DualSourcePassSpec {
            label: "bloom dual",
            sources: [
                (
                    super::BLOOM_SOURCE_TEXTURE_BINDING,
                    super::BLOOM_SOURCE_SAMPLER_BINDING,
                ),
                (
                    super::BLOOM_DETAIL_TEXTURE_BINDING,
                    super::BLOOM_DETAIL_SAMPLER_BINDING,
                ),
            ],
            filters: [
                resonate_rhi::FilterMode::Linear,
                resonate_rhi::FilterMode::Linear,
            ],
            push_bytes: super::FORWARD_BLOOM_PUSH_BYTES,
            error: SceneRendererError::Bloom,
        };
        let up0_state = self.create_dual_source_shader_state(
            device,
            up_vertex.clone(),
            up.clone(),
            &dual,
            SSAO_SLOTS,
        )?;
        let up1_state =
            self.create_dual_source_shader_state(device, up_vertex.clone(), up, &dual, SSAO_SLOTS)?;
        let composite_state =
            self.create_dual_source_shader_state(device, up_vertex, composite, &dual, SSAO_SLOTS)?;

        if let Some(previous) = self.bloom_prefilter.shader.replace(prefilter_state) {
            previous.destroy(device)?;
        }
        self.bloom_prefilter.pipeline = None;
        for (index, state) in [down0_state, down1_state].into_iter().enumerate() {
            if let Some(previous) = self.bloom_down[index].shader.replace(state) {
                previous.destroy(device)?;
            }
            self.bloom_down[index].pipeline = None;
        }
        for (index, state) in [up0_state, up1_state].into_iter().enumerate() {
            if let Some(previous) = self.bloom_up[index].shader.replace(state) {
                previous.destroy(device)?;
            }
            self.bloom_up[index].pipeline = None;
        }
        if let Some(previous) = self.bloom_composite.shader.replace(composite_state) {
            previous.destroy(device)?;
        }
        self.bloom_composite.pipeline = None;
        Ok(())
    }

    /// Point the prefilter and composite scene source at the external HDR
    /// scene color target.
    pub fn set_bloom_source(
        &mut self,
        device: &Device,
        texture: Option<TextureHandle>,
    ) -> Result<(), SceneRendererError> {
        let Some(texture) = texture else {
            return Ok(());
        };
        self.bloom_prefilter.set_source(device, texture)?;
        self.bloom_composite.set_source(device, 0, texture)?;
        Ok(())
    }

    /// Route the bloom prefilter/composite scene source, and the tonemap
    /// source when no bloom composite exists, through a graph-resolved color
    /// resource. Temporal AA passes use this to feed the alternating TAA output
    /// into post-processing without the host rebinding texture handles per frame.
    pub fn set_scene_color_resource(&mut self, resource: Option<ResourceId>) {
        let Some(resource) = resource else {
            return;
        };
        self.bloom_prefilter.resource = Some(resource);
        self.bloom_composite.resources[0] = Some(resource);
        if self.tonemap_resource.is_none() {
            self.tonemap_resource = Some(resource);
        }
    }

    /// Register the bloom graph resources: three mip levels, two upsample
    /// accumulators and the full-resolution composite read by the tonemap pass.
    pub fn set_bloom_resources(
        &mut self,
        mips: [Option<ResourceId>; 3],
        upsample: [Option<ResourceId>; 2],
        composite: Option<ResourceId>,
    ) {
        self.bloom_down[0].resource = mips[0];
        self.bloom_down[1].resource = mips[1];
        self.bloom_up[0].resources = [mips[2], mips[1]];
        self.bloom_up[1].resources = [upsample[0], mips[0]];
        self.bloom_composite.resources = [None, upsample[1]];
        self.tonemap_resource = composite;
        for stage in &mut self.bloom_down {
            stage.texture = None;
        }
        for stage in &mut self.bloom_up {
            stage.textures = [None, None];
        }
        self.bloom_composite.textures[1] = None;
    }

    /// Configure the bloom pass ids in chain order: prefilter, two downsamples,
    /// two upsamples and the composite.
    pub fn set_bloom_passes(
        &mut self,
        prefilter: Option<PassId>,
        downsample: [Option<PassId>; 2],
        upsample: [Option<PassId>; 2],
        composite: Option<PassId>,
    ) {
        self.bloom_prefilter.pass = prefilter;
        self.bloom_down[0].pass = downsample[0];
        self.bloom_down[1].pass = downsample[1];
        self.bloom_up[0].pass = upsample[0];
        self.bloom_up[1].pass = upsample[1];
        self.bloom_composite.pass = composite;
    }

    /// Override the bloom tunables with finite, bounded values.
    pub fn set_bloom_parameters(&mut self, parameters: BloomParameters) {
        let defaults = BloomParameters::default();
        self.bloom_parameters = BloomParameters {
            threshold: if parameters.threshold.is_finite() {
                parameters.threshold.clamp(0.0, 64.0)
            } else {
                defaults.threshold
            },
            knee: if parameters.knee.is_finite() {
                parameters.knee.clamp(1.0e-4, 16.0)
            } else {
                defaults.knee
            },
            intensity: if parameters.intensity.is_finite() {
                parameters.intensity.clamp(0.0, 4.0)
            } else {
                defaults.intensity
            },
            upsample_weight: if parameters.upsample_weight.is_finite() {
                parameters.upsample_weight.clamp(0.0, 4.0)
            } else {
                defaults.upsample_weight
            },
        };
    }

    /// Current bloom tunables.
    pub fn bloom_parameters(&self) -> BloomParameters {
        self.bloom_parameters
    }

    /// Publish the frame-view SSAO flag from the configured shader state.
    fn refresh_ssao_frame_view(&mut self) {
        let enabled = self.ssao_shader.is_some() && self.ssao_blur_shader.is_some();
        self.frame_view.set_ssao(
            enabled,
            self.ssao_parameters.radius,
            self.ssao_parameters.intensity,
        );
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
            false,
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
            false,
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
        let completed = std::mem::take(&mut self.frame_stats);
        self.cumulative_submission_stats.accumulate(&completed);
        let slot = self.pass_buffers.allocate_frame_slot();
        self.frame_slot = Some(slot);
        self.packet = Some(packet);
        self.prepared_frame = None;
        self.prepared_pass_slot = None;
        self.prepared_compute = None;
        self.cull_dispatched = false;
        self.rebuild_draw_plan();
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
        let upload = self
            .slab
            .upload(device, asset_id, mesh)
            .map_err(|error| match error {
                MeshSlabError::Rhi(error) => SceneRendererError::Rhi(error),
                other => SceneRendererError::Scene(other.to_string()),
            })?;
        if upload.rebuilt {
            self.meshes.clear();
            for (id, allocation) in self.slab.allocations() {
                self.meshes.insert(
                    id,
                    GpuMesh {
                        vertex_buffer: self.slab.vertex_buffer(),
                        index_buffer: self.slab.index_buffer(),
                        vertex_offset: allocation.vertex_offset,
                        vertex_count: allocation.vertex_count,
                        index_offset: allocation.index_offset,
                        index_count: allocation.index_count,
                    },
                );
            }
        } else {
            self.meshes.insert(
                asset_id,
                GpuMesh {
                    vertex_buffer: self.slab.vertex_buffer(),
                    index_buffer: self.slab.index_buffer(),
                    vertex_offset: upload.allocation.vertex_offset,
                    vertex_count: upload.allocation.vertex_count,
                    index_offset: upload.allocation.index_offset,
                    index_count: upload.allocation.index_count,
                },
            );
        }
        self.rebuild_draw_plan();
        Ok(())
    }

    pub fn remove_mesh(&mut self, device: &Device, asset_id: u64) -> Result<(), RhiError> {
        let _ = device;
        self.slab.remove(asset_id);
        self.meshes.remove(&asset_id);
        self.rebuild_draw_plan();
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
        self.cloud_shadow_pipeline = None;
        self.cloud_march_pipeline = None;
        self.cloud_composite_pipeline = None;
        self.cloud_shadow_volumetric_pipeline = None;
        self.ssao_pipeline = None;
        self.ssao_blur_pipeline = None;
        self.point_shadow_pipeline = None;
        self.motion_pipeline = None;
        self.taa_pipeline = None;
        self.bloom_prefilter.invalidate();
        for stage in &mut self.bloom_down {
            stage.invalidate();
        }
        for stage in &mut self.bloom_up {
            stage.invalidate();
        }
        self.bloom_composite.invalidate();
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

    fn ensure_point_shadow_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.point_shadow_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.shadow_shader.is_none() {
            return Err(RhiError::InvalidArgument(
                "point shadow pass is configured without a shadow shader".into(),
            ));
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
        // Only this pass targets the point-shadow atlas, so the cached handle
        // is replaced without invalidating the material pipelines.
        let pipeline = self.pipeline_cache.graphics_pipeline(device, desc)?;
        self.point_shadow_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn ensure_motion_vector_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.motion_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        let state = self.motion_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument(
                "motion-vector pass is configured without a shader".to_string(),
            )
        })?;
        let render_pass_desc = device.render_pass_desc(render_pass)?;
        let mut desc =
            GraphicsPipelineDesc::new(state.pipeline_layout, state.vertex_module, render_pass);
        desc.fragment_shader = Some(state.fragment_module);
        desc.vertex_buffers = vec![shadow_vertex_layout()];
        desc.color_targets = render_pass_desc
            .color_attachments
            .iter()
            .map(|attachment| ColorTargetState::new(attachment.format))
            .collect();
        desc.rasterization.cull_mode = CullMode::None;
        desc.depth_stencil = Some(DepthStencilState {
            depth_test: true,
            depth_write: false,
            depth_compare: CompareOp::GreaterOrEqual,
        });
        desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
        let pipeline = self.pipeline_cache.graphics_pipeline(device, desc)?;
        self.motion_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn ensure_taa_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.taa_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        let state = self.taa_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("TAA pass is configured without a shader".to_string())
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
        self.taa_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn record_shadow(&mut self, context: &RenderPassRecordContext<'_>) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        self.refresh_forward_bindings(context.device, context.resources)?;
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
        let plan = self.draw_plan.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("shadow pass requires a prepared draw plan".to_string())
        })?;
        let prepared = if let Some(prepared) = self.prepared_frame {
            prepared
        } else {
            let frame_slot = self.frame_slot.ok_or_else(|| {
                RhiError::InvalidArgument("shadow pass requires a frame packet".to_string())
            })?;
            let point_shadow_data =
                build_point_shadow_frame(view, self.point_shadow_settings).bytes;
            let jittered = self
                .taa_active()
                .then(|| view.jittered_view_proj(viewport.width, viewport.height));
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
                true,
                &point_shadow_data,
                plan,
                jittered,
            )?;
            self.prepared_frame = Some(prepared);
            self.prepared_compute = None;
            self.cull_dispatched = false;
            prepared
        };
        context.encoder.set_graphics_pipeline(pipeline)?;
        self.pass_buffers
            .bind_shadow_slot(context.encoder, prepared.pass_buffers_slot)?;
        let cascades = plan.cascades_set;
        if !cascades.enabled {
            return Ok(());
        }
        let map_size = cascades.map_resolution;
        debug_assert_eq!(area.width, cascades.atlas_width);
        debug_assert_eq!(area.height, map_size);
        let cascade_count = plan.cascade_count;
        let cascade_plans = plan.cascades;
        let indirect = self
            .pass_buffers
            .indirect_buffer(prepared.pass_buffers_slot);
        let vertex_buffer = self.slab.vertex_buffer();
        let index_buffer = self.slab.index_buffer();
        context.encoder.set_vertex_buffer(0, vertex_buffer, 0)?;
        context
            .encoder
            .set_index_buffer(index_buffer, 0, IndexFormat::Uint32)?;
        let mut draws = 0u32;
        for cascade in 0..cascade_count {
            let cascade_plan = cascade_plans[cascade];
            self.frame_stats.cascade_casters[cascade] = cascade_plan.casters;
            self.frame_stats.cascade_culled[cascade] = cascade_plan.culled;
            let range = cascade_plan.commands;
            if range.command_count == 0 {
                continue;
            }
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
            let push = encode_shadow_push(&cascades.matrices[cascade], 0);
            context.encoder.push_constants(push_stages, 0, &push)?;
            context.encoder.draw_indexed_indirect_batch(
                indirect,
                range.byte_offset(),
                range.command_count,
                FORWARD_INDIRECT_COMMAND_BYTES as u32,
            )?;
            draws += 1;
        }
        self.frame_stats.shadow_draw_calls =
            self.frame_stats.shadow_draw_calls.saturating_add(draws);
        self.frame_stats.shadow_batches = self.frame_stats.shadow_batches.saturating_add(draws);
        Ok(())
    }

    fn record_point_shadow(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        self.refresh_forward_bindings(context.device, context.resources)?;
        let settings = self.point_shadow_settings.normalized();
        if !settings.enabled {
            return Ok(());
        }
        let face = settings.face_resolution;
        let atlas_height = face * 2 * settings.max_lights;
        if area.width != face * 3 || area.height != atlas_height {
            return Err(RhiError::InvalidArgument(format!(
                "point shadow atlas {}x{} does not match a {face} texel 3x2 grid per light",
                area.width, area.height
            )));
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
                    "point shadow pass is configured without a shadow shader".into(),
                )
            })?
            .push_stages;
        let pipeline = self
            .point_shadow_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| {
                RhiError::InvalidArgument("point shadow pipeline is not initialized".into())
            })?;
        let viewport = self.scene_viewport.ok_or_else(|| {
            RhiError::InvalidArgument(
                "point shadow pass requires set_scene_viewport before recording".to_string(),
            )
        })?;
        let grid = ClusterGrid::for_viewport(viewport);
        let plan = self.draw_plan.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("point shadow pass requires a prepared draw plan".to_string())
        })?;
        let prepared = if let Some(prepared) = self.prepared_frame {
            prepared
        } else {
            let shadow_enabled = self.shadow_pass.is_some() && self.shadow_shader.is_some();
            let frame_slot = self.frame_slot.ok_or_else(|| {
                RhiError::InvalidArgument("point shadow pass requires a frame packet".to_string())
            })?;
            let point_shadow_data =
                build_point_shadow_frame(view, self.point_shadow_settings).bytes;
            let jittered = self
                .taa_active()
                .then(|| view.jittered_view_proj(viewport.width, viewport.height));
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
                shadow_enabled,
                &point_shadow_data,
                plan,
                jittered,
            )?;
            self.prepared_frame = Some(prepared);
            self.prepared_compute = None;
            self.cull_dispatched = false;
            prepared
        };
        context.encoder.set_graphics_pipeline(pipeline)?;
        self.pass_buffers
            .bind_shadow_slot(context.encoder, prepared.pass_buffers_slot)?;
        let frame = build_point_shadow_frame(view, settings);
        let range = plan.shadow_all;
        if range.command_count == 0 {
            return Ok(());
        }
        let indirect = self
            .pass_buffers
            .indirect_buffer(prepared.pass_buffers_slot);
        let vertex_buffer = self.slab.vertex_buffer();
        let index_buffer = self.slab.index_buffer();
        context.encoder.set_vertex_buffer(0, vertex_buffer, 0)?;
        context
            .encoder
            .set_index_buffer(index_buffer, 0, IndexFormat::Uint32)?;
        let mut draws = 0u32;
        for (slot, light) in frame.lights.iter().enumerate() {
            for (face_index, matrix) in light.matrices.iter().enumerate() {
                let column = face_index as u32 % 3;
                let row = slot as u32 * 2 + (face_index as u32 / 3);
                let origin_x = column * face;
                let origin_y = row * face;
                context.encoder.set_viewport(Viewport {
                    x: origin_x as f32,
                    y: origin_y as f32,
                    width: face as f32,
                    height: face as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                })?;
                context.encoder.set_scissor(Rect2D {
                    x: origin_x as i32,
                    y: origin_y as i32,
                    width: face,
                    height: face,
                })?;
                let push = encode_shadow_push(matrix, 0);
                context.encoder.push_constants(push_stages, 0, &push)?;
                context.encoder.draw_indexed_indirect_batch(
                    indirect,
                    range.byte_offset(),
                    range.command_count,
                    FORWARD_INDIRECT_COMMAND_BYTES as u32,
                )?;
                draws += 1;
            }
        }
        self.frame_stats.point_shadow_draw_calls = self
            .frame_stats
            .point_shadow_draw_calls
            .saturating_add(draws);
        self.frame_stats.point_shadow_batches =
            self.frame_stats.point_shadow_batches.saturating_add(draws);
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
        // The forward Group 2 sets are shared by every pass that binds the
        // scene resources, so the AO descriptor must be updated before the
        // first of them records, not when the forward color pass records: the
        // depth prepass already referenced the same set in this command list.
        self.refresh_forward_bindings(context.device, context.resources)?;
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
        let plan = self.draw_plan.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("depth prepass requires a prepared draw plan".to_string())
        })?;
        let prepared = if let Some(prepared) = self.prepared_frame {
            prepared
        } else {
            let shadow_enabled = self.shadow_pass.is_some() && self.shadow_shader.is_some();
            let frame_slot = self.frame_slot.ok_or_else(|| {
                RhiError::InvalidArgument("scene pass requires a frame packet".to_string())
            })?;
            let point_shadow_data =
                build_point_shadow_frame(view, self.point_shadow_settings).bytes;
            let jittered = self
                .taa_active()
                .then(|| view.jittered_view_proj(viewport.width, viewport.height));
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
                shadow_enabled,
                &point_shadow_data,
                plan,
                jittered,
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
        let range = plan.forward;
        if range.command_count > 0 {
            context
                .encoder
                .set_vertex_buffer(0, self.slab.vertex_buffer(), 0)?;
            context
                .encoder
                .set_index_buffer(self.slab.index_buffer(), 0, IndexFormat::Uint32)?;
            let indirect = self
                .pass_buffers
                .indirect_buffer(prepared.pass_buffers_slot);
            context.encoder.draw_indexed_indirect_batch(
                indirect,
                range.byte_offset(),
                range.command_count,
                FORWARD_INDIRECT_COMMAND_BYTES as u32,
            )?;
            self.frame_stats.depth_prepass_draw_calls =
                self.frame_stats.depth_prepass_draw_calls.saturating_add(1);
            self.frame_stats.scene_draw_calls = self.frame_stats.scene_draw_calls.saturating_add(1);
        }
        Ok(())
    }

    fn record_scene(&mut self, context: &RenderPassRecordContext<'_>) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        self.refresh_forward_bindings(context.device, context.resources)?;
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
        let plan = self.draw_plan.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("scene pass requires a prepared draw plan".to_string())
        })?;
        let prepared = if let Some(prepared) = self.prepared_frame {
            prepared
        } else {
            let shadow_enabled = self.shadow_pass.is_some() && self.shadow_shader.is_some();
            let frame_slot = self.frame_slot.ok_or_else(|| {
                RhiError::InvalidArgument("scene pass requires a frame packet".to_string())
            })?;
            let point_shadow_data =
                build_point_shadow_frame(view, self.point_shadow_settings).bytes;
            let jittered = self
                .taa_active()
                .then(|| view.jittered_view_proj(viewport.width, viewport.height));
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
                shadow_enabled,
                &point_shadow_data,
                plan,
                jittered,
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
        set_scene_viewport(context.encoder, area)?;
        let indirect = self
            .pass_buffers
            .indirect_buffer(prepared.pass_buffers_slot);
        let mut current_material: Option<Option<u64>> = None;
        let mut draws = 0u32;
        let mut material_binds = 0u32;
        let vertex_buffer = self.slab.vertex_buffer();
        let index_buffer = self.slab.index_buffer();
        let mut buffers_bound = false;
        for batch in &plan.batches {
            if batch.commands.command_count == 0 {
                continue;
            }
            let desired = batch.material;
            if current_material != Some(desired) {
                match desired.and_then(|id| self.materials.get(&id)) {
                    Some(material) => material.gpu_material.bind(context.encoder)?,
                    None => self.gpu_material.bind(context.encoder)?,
                }
                current_material = Some(desired);
                material_binds += 1;
            }
            if !buffers_bound {
                context.encoder.set_vertex_buffer(0, vertex_buffer, 0)?;
                context
                    .encoder
                    .set_index_buffer(index_buffer, 0, IndexFormat::Uint32)?;
                buffers_bound = true;
            }
            context.encoder.draw_indexed_indirect_batch(
                indirect,
                batch.commands.byte_offset(),
                batch.commands.command_count,
                FORWARD_INDIRECT_COMMAND_BYTES as u32,
            )?;
            draws += 1;
        }
        self.frame_stats.forward_draw_calls =
            self.frame_stats.forward_draw_calls.saturating_add(draws);
        self.frame_stats.scene_batches = self.frame_stats.scene_batches.saturating_add(draws);
        self.frame_stats.scene_draw_calls = self.frame_stats.scene_draw_calls.saturating_add(draws);
        self.frame_stats.material_binds = self
            .frame_stats
            .material_binds
            .saturating_add(material_binds);
        Ok(())
    }

    fn record_motion_vector(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        self.refresh_forward_bindings(context.device, context.resources)?;
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let Some(view) = packet.primary_view() else {
            return Ok(());
        };
        let pipeline = self
            .motion_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| {
                RhiError::InvalidArgument("motion-vector pipeline is not initialized".into())
            })?;
        let viewport = ViewportExtent {
            width: area.width,
            height: area.height,
        };
        let grid = ClusterGrid::for_viewport(viewport);
        let plan = self.draw_plan.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("motion-vector pass requires a draw plan".to_string())
        })?;
        let prepared = if let Some(prepared) = self.prepared_frame {
            prepared
        } else {
            let shadow_enabled = self.shadow_pass.is_some() && self.shadow_shader.is_some();
            let frame_slot = self.frame_slot.ok_or_else(|| {
                RhiError::InvalidArgument("motion-vector pass requires a frame packet".to_string())
            })?;
            let point_shadow_data =
                build_point_shadow_frame(view, self.point_shadow_settings).bytes;
            let jittered = Some(view.jittered_view_proj(viewport.width, viewport.height));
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
                shadow_enabled,
                &point_shadow_data,
                plan,
                jittered,
            )?;
            self.prepared_frame = Some(prepared);
            self.prepared_compute = None;
            self.cull_dispatched = false;
            prepared
        };
        context.encoder.set_graphics_pipeline(pipeline)?;
        {
            let state = self.motion_shader.as_ref().ok_or_else(|| {
                RhiError::InvalidArgument(
                    "motion-vector pass is configured without a shader".to_string(),
                )
            })?;
            state.write_params(
                context.device,
                prepared.pass_buffers_slot,
                view,
                area.width,
                area.height,
            )?;
            state.bind(context.encoder, prepared.pass_buffers_slot)?;
        }
        set_scene_viewport(context.encoder, area)?;
        let range = plan.forward;
        if range.command_count > 0 {
            context
                .encoder
                .set_vertex_buffer(0, self.slab.vertex_buffer(), 0)?;
            context
                .encoder
                .set_index_buffer(self.slab.index_buffer(), 0, IndexFormat::Uint32)?;
            let indirect = self
                .pass_buffers
                .indirect_buffer(prepared.pass_buffers_slot);
            context.encoder.draw_indexed_indirect_batch(
                indirect,
                range.byte_offset(),
                range.command_count,
                FORWARD_INDIRECT_COMMAND_BYTES as u32,
            )?;
            self.frame_stats.motion_vector_draw_calls =
                self.frame_stats.motion_vector_draw_calls.saturating_add(1);
        }
        Ok(())
    }

    fn record_taa(&mut self, context: &RenderPassRecordContext<'_>) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        self.refresh_taa_sources(context.device, context.resources)?;
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let pipeline = self
            .taa_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| RhiError::InvalidArgument("TAA pipeline is not initialized".into()))?;
        let viewport = ViewportExtent {
            width: area.width,
            height: area.height,
        };
        let reset = self.history_reset_requested
            || packet.reset_history
            || self.last_taa_extent != Some(viewport)
            || self.last_taa_frame.is_none()
            || packet.frame_number
                != self
                    .last_taa_frame
                    .map(|last| last.wrapping_add(1))
                    .unwrap_or(u64::MAX);
        let settings = self.taa_settings.normalized();
        let slot_index = self.frame_slot.unwrap_or(0) % TAA_SLOTS;
        let state = self.taa_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("TAA pass is configured without a shader".to_string())
        })?;
        let mut push = vec![0u8; state.push_bytes as usize];
        write_vec4(
            &mut push,
            0,
            [
                1.0 / area.width.max(1) as f32,
                1.0 / area.height.max(1) as f32,
                0.0,
                0.0,
            ],
        );
        write_vec4(
            &mut push,
            16,
            [
                if reset { 1.0 } else { 0.0 },
                settings.blend_min,
                settings.blend_max,
                settings.clamp_gamma,
            ],
        );
        context.encoder.set_graphics_pipeline(pipeline)?;
        let set = state.slots[slot_index].set;
        let mut bound_group = None;
        for (group, _) in state.textures {
            if bound_group != Some(group) {
                context.encoder.bind_binding_set(group, set, &[])?;
                bound_group = Some(group);
            }
        }
        context
            .encoder
            .push_constants(state.push_stages, 0, &push)?;
        set_scene_viewport(context.encoder, area)?;
        context.encoder.draw(3, 1, 0, 0)?;
        self.frame_stats.taa_draw_calls = self.frame_stats.taa_draw_calls.saturating_add(1);
        self.last_taa_extent = Some(viewport);
        self.last_taa_frame = Some(packet.frame_number);
        self.history_reset_requested = false;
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
        // With bloom the tonemap source is the transient composite instead of
        // the external HDR scene color target.
        if let Some(resource) = self.tonemap_resource {
            let texture = context
                .resources
                .get(resource)
                .and_then(|gpu| gpu.as_texture());
            self.set_tonemap_source(context.device, texture)
                .map_err(|error| RhiError::InvalidArgument(error.to_string()))?;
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
        let mut params = self.sky_parameters;
        if self.atmosphere.is_none() {
            params.atmosphere_enabled = false;
        }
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

    fn ensure_cloud_shadow_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.cloud_shadow_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.cloud_shadow_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let state = self.cloud_shadow_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument(
                "cloud shadow pass is configured without a cloud shadow shader".to_string(),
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
        self.cloud_shadow_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn ensure_cloud_march_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.cloud_march_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.cloud_march_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let state = self.cloud_march_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument(
                "cloud march pass is configured without a cloud shader".to_string(),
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
        self.cloud_march_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn ensure_cloud_composite_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.cloud_composite_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.cloud_composite_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let state = self.cloud_composite_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument(
                "cloud composite pass is configured without a cloud shader".to_string(),
            )
        })?;
        let render_pass_desc = device.render_pass_desc(render_pass)?;
        let mut desc =
            GraphicsPipelineDesc::new(state.pipeline_layout, state.vertex_module, render_pass);
        desc.fragment_shader = Some(state.fragment_module);
        // out = cloudColor * One + sceneColor * transmittance (SrcAlpha).
        let blend = Some(BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::One,
                dst_factor: BlendFactor::SrcAlpha,
                operation: resonate_rhi::BlendOperation::Add,
            },
            alpha: BlendComponent::REPLACE,
        });
        desc.color_targets = render_pass_desc
            .color_attachments
            .iter()
            .map(|attachment| ColorTargetState {
                format: attachment.format,
                blend,
                write_mask: ColorWriteMask::ALL,
            })
            .collect();
        desc.rasterization.cull_mode = CullMode::None;
        desc.dynamic_states = vec![DynamicState::Viewport, DynamicState::Scissor];
        let pipeline = self.pipeline_cache.graphics_pipeline(device, desc)?;
        self.cloud_composite_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn ensure_cloud_shadow_volumetric_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.cloud_shadow_volumetric_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.cloud_shadow_volumetric_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let state = self
            .cloud_shadow_volumetric_shader
            .as_ref()
            .ok_or_else(|| {
                RhiError::InvalidArgument(
                    "cloud shadow pass is configured without a volumetric cloud shader".to_string(),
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
        self.cloud_shadow_volumetric_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    /// Refresh the cloud graph-target views and rebind them into the cloud
    /// descriptor sets only when a graph texture handle changes.
    fn refresh_cloud_sources(
        &mut self,
        device: &Device,
        resources: &crate::execution::RenderResources,
    ) -> Result<(), RhiError> {
        if let Some(resource) = self.cloud_depth_resource
            && let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture())
            && self.cloud_depth_texture != Some(texture)
        {
            let view = create_sampled_source_view(device, texture)?;
            for state in [
                self.cloud_march_shader.as_ref(),
                self.cloud_composite_shader.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                if let Err(error) = state.update_dynamic_texture(device, "sceneDepth", view) {
                    let _ = device.destroy_texture_view(view);
                    return Err(error);
                }
            }
            self.cloud_depth_texture = Some(texture);
            if let Some(previous) = self.cloud_depth_view.replace(view) {
                device.destroy_texture_view(previous)?;
            }
        }
        if let Some(resource) = self.cloud_history_resource
            && let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture())
            && self.cloud_history_texture != Some(texture)
        {
            let view = create_sampled_source_view(device, texture)?;
            if let Some(state) = self.cloud_march_shader.as_ref()
                && let Err(error) = state.update_dynamic_texture(device, "cloudHistory", view)
            {
                let _ = device.destroy_texture_view(view);
                return Err(error);
            }
            self.cloud_history_texture = Some(texture);
            if let Some(previous) = self.cloud_history_view.replace(view) {
                device.destroy_texture_view(previous)?;
            }
        }
        if let Some(resource) = self.cloud_output_resource
            && let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture())
            && self.cloud_output_texture != Some(texture)
        {
            let view = create_sampled_source_view(device, texture)?;
            if let Some(state) = self.cloud_composite_shader.as_ref()
                && let Err(error) = state.update_dynamic_texture(device, "cloudSource", view)
            {
                let _ = device.destroy_texture_view(view);
                return Err(error);
            }
            self.cloud_output_texture = Some(texture);
            if let Some(previous) = self.cloud_output_view.replace(view) {
                device.destroy_texture_view(previous)?;
            }
        }
        Ok(())
    }

    fn cloud_history_reset(&self, packet: &RenderFramePacket, viewport: ViewportExtent) -> bool {
        self.cloud_history_reset_requested
            || packet.reset_history
            || self.last_cloud_extent != Some(viewport)
            || self.last_cloud_frame.is_none()
            || packet.frame_number
                != self
                    .last_cloud_frame
                    .map(|last| last.wrapping_add(1))
                    .unwrap_or(u64::MAX)
    }

    fn record_cloud_march(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        self.refresh_cloud_sources(context.device, context.resources)?;
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let Some(view) = packet.primary_view() else {
            return Ok(());
        };
        let pipeline = self
            .cloud_march_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| {
                RhiError::InvalidArgument("cloud march pipeline is not initialized".into())
            })?;
        let viewport = ViewportExtent {
            width: area.width,
            height: area.height,
        };
        let reset = self.cloud_history_reset(packet, viewport);
        let time = packet.time_seconds;
        let frame_number = packet.frame_number;
        let slot_index = self.frame_slot.unwrap_or(0) % CLOUD_SLOTS;
        let params = self.cloud_parameters;
        let state = self.cloud_march_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument(
                "cloud march pass is configured without a cloud shader".to_string(),
            )
        })?;
        let data = encode_cloud_parameters(
            &state.params_block,
            &params,
            view,
            viewport,
            time,
            frame_number,
            reset,
        )
        .map_err(|error| RhiError::InvalidArgument(error.to_string()))?;
        state.write_parameters(context.device, slot_index, data)?;
        context.encoder.set_graphics_pipeline(pipeline)?;
        state.bind(context.encoder, slot_index)?;
        set_scene_viewport(context.encoder, area)?;
        context.encoder.draw(3, 1, 0, 0)?;
        self.last_cloud_extent = Some(viewport);
        self.last_cloud_frame = Some(frame_number);
        self.cloud_history_reset_requested = false;
        Ok(())
    }

    fn record_cloud_composite(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        self.refresh_cloud_sources(context.device, context.resources)?;
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let Some(view) = packet.primary_view() else {
            return Ok(());
        };
        let pipeline = self
            .cloud_composite_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| {
                RhiError::InvalidArgument("cloud composite pipeline is not initialized".into())
            })?;
        let viewport = ViewportExtent {
            width: area.width,
            height: area.height,
        };
        let time = packet.time_seconds;
        let frame_number = packet.frame_number;
        let slot_index = self.frame_slot.unwrap_or(0) % CLOUD_SLOTS;
        let params = self.cloud_parameters;
        let state = self.cloud_composite_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument(
                "cloud composite pass is configured without a cloud shader".to_string(),
            )
        })?;
        let data = encode_cloud_parameters(
            &state.params_block,
            &params,
            view,
            viewport,
            time,
            frame_number,
            false,
        )
        .map_err(|error| RhiError::InvalidArgument(error.to_string()))?;
        state.write_parameters(context.device, slot_index, data)?;
        context.encoder.set_graphics_pipeline(pipeline)?;
        state.bind(context.encoder, slot_index)?;
        set_scene_viewport(context.encoder, area)?;
        context.encoder.draw(3, 1, 0, 0)
    }

    fn record_cloud_shadow_volumetric(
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
            .cloud_shadow_volumetric_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| {
                RhiError::InvalidArgument(
                    "cloud shadow volumetric pipeline is not initialized".into(),
                )
            })?;
        let viewport = ViewportExtent {
            width: area.width,
            height: area.height,
        };
        let time = packet.time_seconds;
        let frame_number = packet.frame_number;
        let slot_index = self.frame_slot.unwrap_or(0) % CLOUD_SLOTS;
        let params = self.cloud_parameters;
        let state = self
            .cloud_shadow_volumetric_shader
            .as_ref()
            .ok_or_else(|| {
                RhiError::InvalidArgument(
                    "cloud shadow pass is configured without a volumetric cloud shader".to_string(),
                )
            })?;
        let data = encode_cloud_parameters(
            &state.params_block,
            &params,
            view,
            viewport,
            time,
            frame_number,
            false,
        )
        .map_err(|error| RhiError::InvalidArgument(error.to_string()))?;
        state.write_parameters(context.device, slot_index, data)?;
        context.encoder.set_graphics_pipeline(pipeline)?;
        state.bind(context.encoder, slot_index)?;
        set_scene_viewport(context.encoder, area)?;
        context.encoder.draw(3, 1, 0, 0)
    }

    fn record_cloud_shadow(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        if self.cloud_shadow_volumetric_shader.is_some() {
            return self.record_cloud_shadow_volumetric(context);
        }
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let Some(view) = packet.primary_view() else {
            return Ok(());
        };
        let pipeline = self
            .cloud_shadow_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| {
                RhiError::InvalidArgument("cloud shadow pipeline is not initialized".into())
            })?;
        let viewport = ViewportExtent {
            width: area.width,
            height: area.height,
        };
        let grid = ClusterGrid::for_viewport(viewport);
        let mut params = self.sky_parameters;
        if self.atmosphere.is_none() {
            params.atmosphere_enabled = false;
        }
        let state = self.cloud_shadow_shader.as_mut().ok_or_else(|| {
            RhiError::InvalidArgument(
                "cloud shadow pass is configured without a cloud shadow shader".to_string(),
            )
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

    fn record_bloom_prefilter(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        self.bloom_prefilter
            .refresh(context.device, context.resources)?;
        let pipeline = self.bloom_prefilter.ensure_pipeline(
            &mut self.pipeline_cache,
            context.device,
            context.render_pass,
        )?;
        let params = self.bloom_parameters;
        let push_bytes = self
            .bloom_prefilter
            .shader
            .as_ref()
            .map(|state| state.push_bytes)
            .unwrap_or(super::FORWARD_BLOOM_PUSH_BYTES);
        let push = bloom_push(
            push_bytes,
            [0.0, 0.0],
            [params.threshold, params.knee, 1.0, 0.0],
        );
        let slot = self.frame_slot.unwrap_or(0) % SSAO_SLOTS;
        self.bloom_prefilter
            .record(context.encoder, pipeline, slot, area, &push)
    }

    fn record_bloom_down(
        &mut self,
        context: &RenderPassRecordContext<'_>,
        index: usize,
    ) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        let stage = &mut self.bloom_down[index];
        stage.refresh(context.device, context.resources)?;
        let pipeline = stage.ensure_pipeline(
            &mut self.pipeline_cache,
            context.device,
            context.render_pass,
        )?;
        // The source mip is twice the destination extent, so one source
        // texel spans half a destination texel. The fragment shader offsets
        // its four taps by +/-0.5 * texel, which then lands on the source
        // pixel centres that form the 2x2 box.
        let push_bytes = stage
            .shader
            .as_ref()
            .map(|state| state.push_bytes)
            .unwrap_or(super::FORWARD_BLOOM_PUSH_BYTES);
        let push = bloom_push(
            push_bytes,
            [
                0.5 / area.width.max(1) as f32,
                0.5 / area.height.max(1) as f32,
            ],
            [0.0; 4],
        );
        let slot = self.frame_slot.unwrap_or(0) % SSAO_SLOTS;
        stage.record(context.encoder, pipeline, slot, area, &push)
    }

    fn record_bloom_up(
        &mut self,
        context: &RenderPassRecordContext<'_>,
        index: usize,
    ) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        let stage = &mut self.bloom_up[index];
        stage.refresh(context.device, context.resources)?;
        let pipeline = stage.ensure_pipeline(
            &mut self.pipeline_cache,
            context.device,
            context.render_pass,
        )?;
        let push_bytes = stage
            .shader
            .as_ref()
            .map(|state| state.push_bytes)
            .unwrap_or(super::FORWARD_BLOOM_PUSH_BYTES);
        let push = bloom_push(
            push_bytes,
            [
                2.0 / area.width.max(1) as f32,
                2.0 / area.height.max(1) as f32,
            ],
            [self.bloom_parameters.upsample_weight, 0.0, 0.0, 0.0],
        );
        let slot = self.frame_slot.unwrap_or(0) % SSAO_SLOTS;
        stage.record(context.encoder, pipeline, slot, area, &push)
    }

    fn record_bloom_composite(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        self.bloom_composite
            .refresh(context.device, context.resources)?;
        let pipeline = self.bloom_composite.ensure_pipeline(
            &mut self.pipeline_cache,
            context.device,
            context.render_pass,
        )?;
        let push_bytes = self
            .bloom_composite
            .shader
            .as_ref()
            .map(|state| state.push_bytes)
            .unwrap_or(super::FORWARD_BLOOM_PUSH_BYTES);
        let push = bloom_push(
            push_bytes,
            [0.0, 0.0],
            [self.bloom_parameters.intensity, 0.0, 0.0, 0.0],
        );
        let slot = self.frame_slot.unwrap_or(0) % SSAO_SLOTS;
        self.bloom_composite
            .record(context.encoder, pipeline, slot, area, &push)
    }

    fn ensure_ssao_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.ssao_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.ssao_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let state = self.ssao_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("ssao pass is configured without a shader".to_string())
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
        self.ssao_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    fn ensure_ssao_blur_pipeline(
        &mut self,
        device: &Device,
        render_pass: RenderPassHandle,
    ) -> Result<GraphicsPipelineHandle, RhiError> {
        if let Some((bound_render_pass, pipeline)) = self.ssao_blur_pipeline
            && bound_render_pass == render_pass
        {
            return Ok(pipeline);
        }
        if self.ssao_blur_pipeline.is_some() {
            self.invalidate_graphics_pipelines(device)?;
        }
        let state = self.ssao_blur_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("ssao blur pass is configured without a shader".to_string())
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
        self.ssao_blur_pipeline = Some((render_pass, pipeline));
        Ok(pipeline)
    }

    /// Release every sampled view and descriptor binding the renderer caches
    /// for graph targets before those targets are rebuilt or destroyed.
    ///
    /// Call only after in-flight frames have drained. The next recorded pass
    /// lazily recreates the views from the new graph resources.
    pub fn release_target_sources(&mut self, device: &Device) -> Result<(), RhiError> {
        let placeholder = self
            .textures
            .texture(PLACEHOLDER_WHITE_ASSET_ID)
            .map(|texture| texture.view)
            .ok_or_else(|| {
                RhiError::InvalidArgument("placeholder texture is missing".to_string())
            })?;
        self.release_taa_sources(device)?;
        self.release_cloud_sources(device)?;
        self.release_ssao_sources(device, placeholder)?;
        self.bloom_prefilter.release_source(device, placeholder)?;
        for stage in &mut self.bloom_down {
            stage.release_source(device, placeholder)?;
        }
        for stage in &mut self.bloom_up {
            stage.release_sources(device, placeholder)?;
        }
        self.bloom_composite.release_sources(device, placeholder)?;
        self.pass_buffers.release_ssao_texture(device)?;
        self.ssao_bound_texture = None;
        release_fullscreen_source(
            device,
            &self.tonemap_shader,
            &mut self.tonemap_texture,
            &mut self.tonemap_view,
            placeholder,
        )?;
        release_fullscreen_source(
            device,
            &self.fxaa_shader,
            &mut self.fxaa_texture,
            &mut self.fxaa_view,
            placeholder,
        )?;
        release_fullscreen_source(
            device,
            &self.present_blit_shader,
            &mut self.present_blit_texture,
            &mut self.present_blit_view,
            placeholder,
        )?;
        Ok(())
    }

    /// Release the SSAO source views bound into the SSAO pass descriptor sets.
    fn release_ssao_sources(
        &mut self,
        device: &Device,
        placeholder: TextureViewHandle,
    ) -> Result<(), RhiError> {
        if self.ssao_depth_view.is_some() {
            if let Some(state) = self.ssao_shader.as_ref() {
                state.write_source(device, placeholder)?;
            }
            if let Some(state) = self.ssao_blur_shader.as_ref() {
                state.write_source(device, 0, placeholder)?;
            }
        }
        if self.ssao_raw_view.is_some()
            && let Some(state) = self.ssao_blur_shader.as_ref()
        {
            state.write_source(device, 1, placeholder)?;
        }
        self.ssao_depth_texture = None;
        self.ssao_raw_texture = None;
        for view in [self.ssao_depth_view.take(), self.ssao_raw_view.take()]
            .into_iter()
            .flatten()
        {
            device.destroy_texture_view(view)?;
        }
        Ok(())
    }

    /// Refresh the SSAO pass sources from the graph resources.
    ///
    /// Views are recreated only when the transient handle changes, which
    /// happens after a resolution change and after the frame loop has drained
    /// in-flight work.
    fn refresh_ssao_sources(
        &mut self,
        device: &Device,
        resources: &crate::execution::RenderResources,
    ) -> Result<(), RhiError> {
        if let Some(resource) = self.ssao_depth_resource
            && let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture())
            && self.ssao_depth_texture != Some(texture)
        {
            let view = create_sampled_source_view(device, texture)?;
            if let Some(state) = self.ssao_shader.as_ref()
                && let Err(error) = state.write_source(device, view)
            {
                let _ = device.destroy_texture_view(view);
                return Err(error);
            }
            if let Some(state) = self.ssao_blur_shader.as_ref()
                && let Err(error) = state.write_source(device, 0, view)
            {
                let _ = device.destroy_texture_view(view);
                return Err(error);
            }
            self.ssao_depth_texture = Some(texture);
            if let Some(previous) = self.ssao_depth_view.replace(view) {
                device.destroy_texture_view(previous)?;
            }
        }
        if let Some(resource) = self.ssao_raw_resource
            && let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture())
            && self.ssao_raw_texture != Some(texture)
        {
            let view = create_sampled_source_view(device, texture)?;
            if let Some(state) = self.ssao_blur_shader.as_ref()
                && let Err(error) = state.write_source(device, 1, view)
            {
                let _ = device.destroy_texture_view(view);
                return Err(error);
            }
            self.ssao_raw_texture = Some(texture);
            if let Some(previous) = self.ssao_raw_view.replace(view) {
                device.destroy_texture_view(previous)?;
            }
        }
        Ok(())
    }

    /// Point the forward Group 2 sets at the blurred AO target.
    fn refresh_ssao_forward_binding(
        &mut self,
        device: &Device,
        resources: &crate::execution::RenderResources,
    ) -> Result<(), RhiError> {
        if self.ssao_shader.is_none() || self.ssao_blur_shader.is_none() {
            return Ok(());
        }
        let Some(resource) = self.ssao_resource else {
            return Ok(());
        };
        let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture()) else {
            return Ok(());
        };
        if self.ssao_bound_texture == Some(texture) {
            return Ok(());
        }
        self.pass_buffers.set_ssao_texture(device, texture)?;
        self.ssao_bound_texture = Some(texture);
        Ok(())
    }

    /// Point the forward Group 2 sets at the point-shadow atlas.
    fn refresh_point_shadow_binding(
        &mut self,
        device: &Device,
        resources: &crate::execution::RenderResources,
    ) -> Result<(), RhiError> {
        let Some(resource) = self.point_shadow_resource else {
            return Ok(());
        };
        let Some(texture) = resources.get(resource).and_then(|gpu| gpu.as_texture()) else {
            return Ok(());
        };
        if self.point_shadow_bound_texture == Some(texture) {
            return Ok(());
        }
        self.pass_buffers
            .set_point_shadow_texture(device, texture)?;
        self.point_shadow_bound_texture = Some(texture);
        Ok(())
    }

    fn taa_active(&self) -> bool {
        self.taa_pass.is_some() && self.taa_shader.is_some()
    }

    /// Refresh the three TAA sampled sources from the graph resources.
    fn refresh_taa_sources(
        &mut self,
        device: &Device,
        resources: &crate::execution::RenderResources,
    ) -> Result<(), RhiError> {
        if let Some(shader) = self.taa_shader.as_mut() {
            shader.ensure_sets(device)?;
        }
        set_taa_source(
            device,
            self.taa_shader.as_ref(),
            0,
            self.taa_scene_resource,
            resources,
            &mut self.taa_scene_texture,
            &mut self.taa_scene_view,
        )?;
        set_taa_source(
            device,
            self.taa_shader.as_ref(),
            1,
            self.taa_motion_resource,
            resources,
            &mut self.taa_motion_texture,
            &mut self.taa_motion_view,
        )?;
        set_taa_source(
            device,
            self.taa_shader.as_ref(),
            2,
            self.taa_history_resource,
            resources,
            &mut self.taa_history_texture,
            &mut self.taa_history_view,
        )?;
        Ok(())
    }

    /// Refresh every Group 2 descriptor that depends on a transient target.
    fn refresh_forward_bindings(
        &mut self,
        device: &Device,
        resources: &crate::execution::RenderResources,
    ) -> Result<(), RhiError> {
        self.refresh_ssao_forward_binding(device, resources)?;
        self.refresh_point_shadow_binding(device, resources)
    }

    /// Projection terms of the primary view, packed as
    /// `[P00, P11, P22, P23]`. Returns `None` when the matrix is not a
    /// standard reverse-Z perspective projection.
    fn ssao_projection_terms(view: &crate::extract::RenderView) -> Option<[f32; 4]> {
        let cols = &view.view_proj.cols;
        let row0 = resonate_math::Vec3::new(cols[0].x, cols[1].x, cols[2].x);
        let row1 = resonate_math::Vec3::new(cols[0].y, cols[1].y, cols[2].y);
        let row2 = resonate_math::Vec3::new(cols[0].z, cols[1].z, cols[2].z);
        let row3 = resonate_math::Vec3::new(cols[0].w, cols[1].w, cols[2].w);
        let p00 = row0.length();
        let p11 = row1.length();
        let p22 = row2.length();
        let forward_length = row3.length();
        if !p00.is_finite()
            || !p11.is_finite()
            || !p22.is_finite()
            || p00.abs() < 1.0e-6
            || p11.abs() < 1.0e-6
            || (forward_length - 1.0).abs() > 1.0e-2
        {
            return None;
        }
        let eye = view.world_position;
        let p23 = cols[3].z - p22 * row3.dot(eye);
        if !p23.is_finite() {
            return None;
        }
        Some([p00, p11, p22, p23])
    }

    fn record_ssao(&mut self, context: &RenderPassRecordContext<'_>) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        self.refresh_ssao_sources(context.device, context.resources)?;
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let Some(view) = packet.primary_view() else {
            return Ok(());
        };
        if self.ssao_depth_view.is_none() {
            return Err(RhiError::InvalidArgument(
                "ssao pass requires the prepass depth resource".to_string(),
            ));
        }
        let projection = Self::ssao_projection_terms(view).ok_or_else(|| {
            RhiError::InvalidArgument(
                "ssao requires a reverse-Z perspective primary view".to_string(),
            )
        })?;
        let pipeline = self
            .ssao_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| RhiError::InvalidArgument("ssao pipeline is not initialized".into()))?;
        let params = self.ssao_parameters;
        let slot_index = self.frame_slot.unwrap_or(0) % SSAO_SLOTS;
        let state = self.ssao_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("ssao pass is configured without a shader".to_string())
        })?;
        let texture_group = state.texture_group;
        let sampler_group = state.sampler_group;
        let push_stages = state.push_stages;
        let set = state.slots[slot_index].set;
        let mut push = vec![0u8; state.push_bytes as usize];
        write_vec4(&mut push, 0, projection);
        write_vec4(
            &mut push,
            16,
            [
                area.width as f32,
                area.height as f32,
                params.radius,
                params.bias,
            ],
        );
        write_vec4(&mut push, 32, [params.intensity, 0.0, -1.0, 0.0]);
        write_vec4(&mut push, 48, [0.25, 50.0, 100.0, 0.0]);
        context.encoder.set_graphics_pipeline(pipeline)?;
        context.encoder.bind_binding_set(texture_group, set, &[])?;
        if sampler_group != texture_group {
            context.encoder.bind_binding_set(sampler_group, set, &[])?;
        }
        context.encoder.push_constants(push_stages, 0, &push)?;
        set_scene_viewport(context.encoder, area)?;
        context.encoder.draw(3, 1, 0, 0)
    }

    fn record_ssao_blur(&mut self, context: &RenderPassRecordContext<'_>) -> Result<(), RhiError> {
        let area = context.render_area;
        if area.width == 0 || area.height == 0 {
            return Ok(());
        }
        self.refresh_ssao_sources(context.device, context.resources)?;
        let Some(packet) = self.packet.as_ref() else {
            return Ok(());
        };
        let Some(view) = packet.primary_view() else {
            return Ok(());
        };
        if self.ssao_depth_view.is_none() || self.ssao_raw_view.is_none() {
            return Err(RhiError::InvalidArgument(
                "ssao blur pass requires the depth and raw AO resources".to_string(),
            ));
        }
        let projection = Self::ssao_projection_terms(view).ok_or_else(|| {
            RhiError::InvalidArgument(
                "ssao blur requires a reverse-Z perspective primary view".to_string(),
            )
        })?;
        let pipeline = self
            .ssao_blur_pipeline
            .map(|(_, handle)| handle)
            .ok_or_else(|| {
                RhiError::InvalidArgument("ssao blur pipeline is not initialized".into())
            })?;
        let params = self.ssao_parameters;
        let slot_index = self.frame_slot.unwrap_or(0) % SSAO_SLOTS;
        let state = self.ssao_blur_shader.as_ref().ok_or_else(|| {
            RhiError::InvalidArgument("ssao blur pass is configured without a shader".to_string())
        })?;
        let push_stages = state.push_stages;
        let set = state.slots[slot_index].set;
        let texture_group = state.textures[0].0;
        let second_group = state.textures[1].0;
        let mut push = vec![0u8; state.push_bytes as usize];
        write_vec4(&mut push, 0, projection);
        write_vec4(
            &mut push,
            16,
            [
                1.0 / area.width.max(1) as f32,
                1.0 / area.height.max(1) as f32,
                0.0,
                0.0,
            ],
        );
        write_vec4(&mut push, 32, [params.blur_depth_threshold, 0.0, -1.0, 0.0]);
        context.encoder.set_graphics_pipeline(pipeline)?;
        context.encoder.bind_binding_set(texture_group, set, &[])?;
        if second_group != texture_group {
            context.encoder.bind_binding_set(second_group, set, &[])?;
        }
        context.encoder.push_constants(push_stages, 0, &push)?;
        set_scene_viewport(context.encoder, area)?;
        context.encoder.draw(3, 1, 0, 0)
    }

    pub fn destroy(mut self, device: &Device) -> Result<(), RhiError> {
        self.pipeline = None;
        self.depth_pipeline = None;
        self.shadow_pipeline = None;
        self.motion_pipeline = None;
        self.taa_pipeline = None;
        self.present_blit_pipeline = None;
        self.tonemap_pipeline = None;
        self.fxaa_pipeline = None;
        self.sky_pipeline = None;
        self.cloud_shadow_pipeline = None;
        let mut first_error = None;
        self.meshes.clear();
        for material in self.materials.into_values() {
            record_error(&mut first_error, material.gpu_material.destroy(device));
        }
        record_error(&mut first_error, self.gpu_material.destroy(device));
        record_error(&mut first_error, self.frame_view.destroy(device));
        // The motion shader's binding sets reference pass-buffer instance
        // storage, so release those sets before the slot buffers.
        if let Some(shader) = self.motion_shader.take() {
            record_error(&mut first_error, shader.destroy(device));
        }
        if let Some(shader) = self.taa_shader.take() {
            record_error(&mut first_error, shader.destroy(device));
        }
        record_error(&mut first_error, self.pass_buffers.destroy(device));
        for view in [
            self.taa_scene_view.take(),
            self.taa_motion_view.take(),
            self.taa_history_view.take(),
        ]
        .into_iter()
        .flatten()
        {
            record_error(&mut first_error, device.destroy_texture_view(view));
        }
        // Cloud parameter binding sets reference textures owned by the texture
        // cache, so release the cloud states and graph-target views first.
        if let Some(cloud) = self.cloud_march_shader.take() {
            record_error(&mut first_error, cloud.destroy(device));
        }
        if let Some(cloud) = self.cloud_composite_shader.take() {
            record_error(&mut first_error, cloud.destroy(device));
        }
        if let Some(cloud) = self.cloud_shadow_volumetric_shader.take() {
            record_error(&mut first_error, cloud.destroy(device));
        }
        for view in [
            self.cloud_depth_view.take(),
            self.cloud_history_view.take(),
            self.cloud_output_view.take(),
        ]
        .into_iter()
        .flatten()
        {
            record_error(&mut first_error, device.destroy_texture_view(view));
        }
        record_error(&mut first_error, self.slab.destroy(device));
        // Sky and cloud-shadow parameter slots may reference atmosphere LUT
        // textures owned by the texture cache, so release their binding sets
        // before the cache destroys those views.
        if let Some(sky) = self.sky_shader.take() {
            record_error(&mut first_error, sky.destroy(device));
        }
        if let Some(cloud) = self.cloud_shadow_shader.take() {
            record_error(&mut first_error, cloud.destroy(device));
        }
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
        if let Some(texture) = self.cloud_shadow_texture.take() {
            record_error(&mut first_error, device.destroy_texture(texture));
        }
        if let Some(ssao) = self.ssao_shader.take() {
            record_error(&mut first_error, ssao.destroy(device));
        }
        if let Some(blur) = self.ssao_blur_shader.take() {
            record_error(&mut first_error, blur.destroy(device));
        }
        if let Some(view) = self.ssao_depth_view.take() {
            record_error(&mut first_error, device.destroy_texture_view(view));
        }
        if let Some(view) = self.ssao_raw_view.take() {
            record_error(&mut first_error, device.destroy_texture_view(view));
        }
        record_error(&mut first_error, self.bloom_prefilter.destroy(device));
        for stage in self.bloom_down {
            record_error(&mut first_error, stage.destroy(device));
        }
        for stage in self.bloom_up {
            record_error(&mut first_error, stage.destroy(device));
        }
        record_error(&mut first_error, self.bloom_composite.destroy(device));
        // Fullscreen, SSAO and bloom binding sets may point at the placeholder
        // view after a target rebuild release, so the texture cache goes last.
        record_error(&mut first_error, self.textures.destroy(device));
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
        // Compute passes can be the first pass to bind the shared scene set.
        self.refresh_forward_bindings(context.device, context.resources)?;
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
            let plan = self.draw_plan.as_ref().ok_or_else(|| {
                RhiError::InvalidArgument(
                    "compute scene pass requires a prepared draw plan".to_string(),
                )
            })?;
            let gpu_cluster_build =
                self.cluster_compute.is_some() && self.cluster_build_pass.is_some();
            let shadow_enabled = self.shadow_pass.is_some() && self.shadow_shader.is_some();
            let frame_slot = self.frame_slot.ok_or_else(|| {
                RhiError::InvalidArgument("compute scene pass requires a frame packet".to_string())
            })?;
            let point_shadow_data =
                build_point_shadow_frame(view, self.point_shadow_settings).bytes;
            let slot = self.pass_buffers.prepare_compute_slot(
                context.device,
                frame_slot,
                view,
                viewport,
                grid,
                gpu_cluster_build,
                shadow_enabled,
                &point_shadow_data,
                plan,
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
        if Some(context.pass) == self.motion_pass {
            self.ensure_motion_vector_pipeline(context.device, context.render_pass)?;
            return self.record_motion_vector(context);
        }
        if Some(context.pass) == self.taa_pass {
            self.ensure_taa_pipeline(context.device, context.render_pass)?;
            return self.record_taa(context);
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
        if Some(context.pass) == self.cloud_shadow_pass {
            if self.cloud_shadow_volumetric_shader.is_some() {
                self.ensure_cloud_shadow_volumetric_pipeline(context.device, context.render_pass)?;
            } else {
                self.ensure_cloud_shadow_pipeline(context.device, context.render_pass)?;
            }
            return self.record_cloud_shadow(context);
        }
        if Some(context.pass) == self.cloud_march_pass {
            self.ensure_cloud_march_pipeline(context.device, context.render_pass)?;
            return self.record_cloud_march(context);
        }
        if Some(context.pass) == self.cloud_composite_pass {
            self.ensure_cloud_composite_pipeline(context.device, context.render_pass)?;
            return self.record_cloud_composite(context);
        }
        if Some(context.pass) == self.ssao_pass {
            self.ensure_ssao_pipeline(context.device, context.render_pass)?;
            return self.record_ssao(context);
        }
        if Some(context.pass) == self.ssao_blur_pass {
            self.ensure_ssao_blur_pipeline(context.device, context.render_pass)?;
            return self.record_ssao_blur(context);
        }
        if Some(context.pass) == self.bloom_prefilter.pass {
            return self.record_bloom_prefilter(context);
        }
        if self
            .bloom_down
            .iter()
            .any(|stage| Some(context.pass) == stage.pass)
        {
            let index = self
                .bloom_down
                .iter()
                .position(|stage| Some(context.pass) == stage.pass)
                .unwrap();
            return self.record_bloom_down(context, index);
        }
        if self
            .bloom_up
            .iter()
            .any(|stage| Some(context.pass) == stage.pass)
        {
            let index = self
                .bloom_up
                .iter()
                .position(|stage| Some(context.pass) == stage.pass)
                .unwrap();
            return self.record_bloom_up(context, index);
        }
        if Some(context.pass) == self.bloom_composite.pass {
            return self.record_bloom_composite(context);
        }
        if Some(context.pass) == self.point_shadow_pass {
            self.ensure_point_shadow_pipeline(context.device, context.render_pass)?;
            return self.record_point_shadow(context);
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
    shadow_enabled: bool,
    point_shadow_data: &[u8],
    plan: &SceneDrawPlan,
    jittered_view_proj: Option<resonate_math::Mat4>,
) -> Result<PreparedFrame, RhiError> {
    let frame_view_slot = frame_view.prepare_next(
        device,
        view,
        grid,
        viewport,
        tint,
        exposure,
        jittered_view_proj,
    )?;
    let pass_buffers_slot = match prepared_pass_slot.take() {
        Some((slot, prepared_viewport)) if prepared_viewport == viewport => slot,
        Some((_, prepared_viewport)) => {
            return Err(RhiError::InvalidArgument(format!(
                "compute scene pass viewport {}x{} does not match the render area {}x{}",
                prepared_viewport.width, prepared_viewport.height, viewport.width, viewport.height
            )));
        }
        None => pass_buffers.prepare_next(
            device,
            slot_index,
            view,
            viewport,
            grid,
            shadow_enabled,
            point_shadow_data,
            plan,
        )?,
    };
    Ok(PreparedFrame {
        frame_view_slot,
        pass_buffers_slot,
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
            VertexAttribute {
                location: 3,
                format: VertexFormat::Float32x4,
                offset: 32,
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

/// Write an optional sky parameter field.
///
/// Cloud fields were added after the first sky shaders shipped, so a cooked
/// shader that predates them simply lacks the field; skipping the write keeps
/// those materials loading with the cloud layer absent instead of failing.
fn write_optional_sky_vec4(
    bytes: &mut [u8],
    block: &ParameterBlockArtifact,
    name: &str,
    values: [f32; 4],
) {
    if let Some(field) = block.field(name)
        && let Some(offset) = field.offset
        && offset as usize + 16 <= bytes.len()
    {
        write_sky_vec4(bytes, offset, values);
    }
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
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
    // Cloud layer fields. The defaults, the material mapping and the shader
    // evaluation all clamp to the same ranges, so a malformed override cannot
    // push the noise or transmittance functions out of their valid domain.
    let cloud_coverage = if params.cloud_enabled {
        params.cloud_coverage.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cloud_enabled = cloud_coverage > 0.0;
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "cloudShape",
        [
            cloud_coverage,
            finite_or(params.cloud_density, 1.0).max(0.0),
            finite_or(params.cloud_layer_height, 900.0).max(1.0),
            finite_or(params.cloud_layer_thickness, 320.0).max(0.0),
        ],
    );
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "cloudWind",
        [
            finite_or(params.cloud_wind[0], 0.0),
            finite_or(params.cloud_wind[1], 0.0),
            finite_or(params.cloud_time, 0.0),
            finite_or(params.cloud_noise_scale, 0.0012).max(1.0e-6),
        ],
    );
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "cloudDetail",
        [
            params.cloud_detail.clamp(0.0, 1.0),
            finite_or(params.cloud_sun_scatter, 0.65).max(0.0),
            finite_or(params.cloud_horizon_fade, 0.12).max(0.0),
            params.cloud_shadow_strength.clamp(0.0, 1.0),
        ],
    );
    let [cr, cg, cb] = params.cloud_color;
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "cloudColor",
        [
            finite_or(cr, 0.86).max(0.0),
            finite_or(cg, 0.89).max(0.0),
            finite_or(cb, 0.94).max(0.0),
            0.0,
        ],
    );
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "cloudShadow",
        [
            if cloud_enabled { 1.0 } else { 0.0 },
            finite_or(params.cloud_shadow_region, 320.0).max(1.0),
            0.0,
            0.0,
        ],
    );
    write_optional_sky_vec4(
        &mut bytes,
        block,
        "atmosphere",
        [
            if params.atmosphere_enabled { 1.0 } else { 0.0 },
            finite_or(params.atmosphere_intensity, 10.0).max(0.0),
            finite_or(params.atmosphere_height, 100_000.0).max(1.0),
            0.0,
        ],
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

const CLOUD_PARAMETER_FIELDS: [&str; 21] = [
    "viewProjInv0",
    "viewProjInv1",
    "viewProjInv2",
    "viewProjInv3",
    "prevViewProj0",
    "prevViewProj1",
    "prevViewProj2",
    "prevViewProj3",
    "cameraPos",
    "sunDir",
    "sunColor",
    "ambient",
    "layer",
    "shape",
    "wind",
    "lighting",
    "phase",
    "steps",
    "viewport",
    "shadow",
    "misc",
];

/// Validate the reflected uniform fields of the volumetric cloud block.
fn validate_cloud_parameter_block(
    block: &ParameterBlockArtifact,
) -> Result<(), SceneRendererError> {
    for name in CLOUD_PARAMETER_FIELDS {
        let field = block.field(name).ok_or_else(|| {
            SceneRendererError::Cloud(format!(
                "cloud parameter block '{CLOUD_PARAMS_BLOCK}' is missing field '{name}'"
            ))
        })?;
        if field.slang_type != "float4" {
            return Err(SceneRendererError::Cloud(format!(
                "cloud parameter field '{name}' must be float4, found '{}'",
                field.slang_type
            )));
        }
        if field.offset.is_none() {
            return Err(SceneRendererError::Cloud(format!(
                "cloud parameter field '{name}' has no reflected uniform offset"
            )));
        }
    }
    Ok(())
}

fn cloud_field_offset(
    block: &ParameterBlockArtifact,
    name: &str,
) -> Result<u32, SceneRendererError> {
    block
        .field(name)
        .and_then(|field| field.offset)
        .ok_or_else(|| {
            SceneRendererError::Cloud(format!(
                "cloud parameter block '{CLOUD_PARAMS_BLOCK}' is missing field '{name}'"
            ))
        })
}

/// Encode the volumetric cloud parameter block for one frame.
#[allow(clippy::too_many_arguments)]
fn encode_cloud_parameters(
    block: &ParameterBlockArtifact,
    params: &CloudParameters,
    view: &crate::extract::RenderView,
    viewport: ViewportExtent,
    time: f32,
    frame_index: u64,
    reset_history: bool,
) -> Result<Vec<u8>, SceneRendererError> {
    let params = params.normalized();
    let mut bytes = vec![0u8; block.size_bytes as usize];
    let inverse = view
        .view_proj
        .inverse()
        .unwrap_or(resonate_math::Mat4::IDENTITY);
    for (index, column) in inverse.cols.iter().enumerate() {
        let name = CLOUD_PARAMETER_FIELDS[index];
        write_sky_vec4(
            &mut bytes,
            cloud_field_offset(block, name)?,
            [column.x, column.y, column.z, column.w],
        );
    }
    for (index, column) in view.previous_view_proj.cols.iter().enumerate() {
        let name = CLOUD_PARAMETER_FIELDS[4 + index];
        write_sky_vec4(
            &mut bytes,
            cloud_field_offset(block, name)?,
            [column.x, column.y, column.z, column.w],
        );
    }
    let (sun_direction, sun_color) = directional_light(view);
    let sun_color = [
        sun_color[0] * params.sun_transmittance[0],
        sun_color[1] * params.sun_transmittance[1],
        sun_color[2] * params.sun_transmittance[2],
        sun_color[3],
    ];
    let fields: [(&str, [f32; 4]); 11] = [
        (
            "cameraPos",
            [
                view.world_position.x,
                view.world_position.y,
                view.world_position.z,
                time,
            ],
        ),
        ("sunDir", sun_direction),
        ("sunColor", sun_color),
        (
            "ambient",
            [
                params.ambient_color[0],
                params.ambient_color[1],
                params.ambient_color[2],
                params.ambient_gain,
            ],
        ),
        (
            "layer",
            [
                params.base_height,
                params.thickness,
                params.coverage,
                params.extinction,
            ],
        ),
        (
            "shape",
            [
                params.shape_scale,
                params.detail_scale,
                params.weather_scale,
                params.detail_erosion,
            ],
        ),
        ("wind", [params.wind[0], params.wind[1], 0.0, 0.0]),
        (
            "lighting",
            [
                params.albedo[0],
                params.albedo[1],
                params.albedo[2],
                params.powder,
            ],
        ),
        (
            "phase",
            [
                params.forward_scattering,
                params.back_scattering,
                params.phase_mix,
                params.multi_scatter,
            ],
        ),
        (
            "steps",
            [
                params.march_steps as f32,
                params.light_steps as f32,
                params.max_distance,
                params.history_weight,
            ],
        ),
        (
            "viewport",
            [
                viewport.width as f32,
                viewport.height as f32,
                1.0 / viewport.width.max(1) as f32,
                1.0 / viewport.height.max(1) as f32,
            ],
        ),
    ];
    for (name, values) in fields {
        write_sky_vec4(&mut bytes, cloud_field_offset(block, name)?, values);
    }
    write_sky_vec4(
        &mut bytes,
        cloud_field_offset(block, "shadow")?,
        [
            params.shadow_region,
            if reset_history { 1.0 } else { 0.0 },
            params.shadow_strength,
            frame_index as f32,
        ],
    );
    write_sky_vec4(
        &mut bytes,
        cloud_field_offset(block, "misc")?,
        [
            if params.shadow_enabled { 1.0 } else { 0.0 },
            CLOUD_SCATTER_MAX_OPTICAL_DEPTH,
            0.0,
            0.0,
        ],
    );
    Ok(bytes)
}

fn record_error(slot: &mut Option<RhiError>, result: Result<(), RhiError>) {
    if slot.is_none() {
        *slot = result.err();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::{RenderLight, RenderView};

    fn view_with_lights(lights: Vec<RenderLight>) -> RenderView {
        RenderView {
            view_id: 0,
            view_proj: resonate_math::Mat4::IDENTITY,
            previous_view_proj: resonate_math::Mat4::IDENTITY,
            world_position: resonate_math::Vec3::ZERO,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
            items: Vec::new(),
            shadow_casters: Vec::new(),
            lights,
        }
    }

    fn point(position: [f32; 3], radius: f32, intensity: f32) -> RenderLight {
        RenderLight::Point {
            position: resonate_math::Vec3::new(position[0], position[1], position[2]),
            radius,
            color: resonate_math::Vec3::new(1.0, 1.0, 1.0),
            intensity,
        }
    }

    fn read_f32(bytes: &[u8], offset: usize) -> f32 {
        f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    #[test]
    fn point_shadow_selection_orders_by_influence_and_clamps() {
        let view = view_with_lights(vec![
            point([1.0, 0.0, 0.0], 1.0, 1.0),
            point([2.0, 0.0, 0.0], 1.0, 8.0),
            point([3.0, 0.0, 0.0], 1.0, 4.0),
        ]);
        let settings = PointShadowSettings {
            enabled: true,
            max_lights: 9,
            face_resolution: 512,
        };
        let frame = build_point_shadow_frame(&view, settings);
        let settings = settings.normalized();
        assert_eq!(settings.max_lights, 4);
        assert_eq!(settings.face_resolution, 256);
        assert_eq!(frame.lights.len(), 3);
        assert_eq!(frame.bytes.len(), FORWARD_POINT_SHADOW_DATA_BYTES as usize);

        let params = |slot: usize| {
            let base = slot * FORWARD_POINT_SHADOW_ENTRY_BYTES as usize + 384;
            (
                read_f32(&frame.bytes, base),
                read_f32(&frame.bytes, base + 4),
                read_f32(&frame.bytes, base + 16),
            )
        };
        // The nearest light sits inside its own radius, so it wins; the rest
        // follow by influence and then by buffer index.
        assert_eq!(params(0).2, 1.0);
        assert_eq!(params(1).2, 2.0);
        assert_eq!(params(2).2, 3.0);
        assert_eq!(params(0).0 as u32, 256);
        assert_eq!(params(0).1, 8.0);
        assert_eq!(
            read_f32(
                &frame.bytes,
                3 * FORWARD_POINT_SHADOW_ENTRY_BYTES as usize + 396
            ),
            0.0
        );
    }

    #[test]
    fn point_shadow_selection_is_empty_when_disabled() {
        let view = view_with_lights(vec![point([1.0, 0.0, 0.0], 1.0, 1.0)]);
        let frame = build_point_shadow_frame(
            &view,
            PointShadowSettings {
                enabled: false,
                max_lights: 2,
                face_resolution: 256,
            },
        );
        assert!(frame.lights.is_empty());
        assert!(frame.bytes.iter().all(|byte| *byte == 0));
    }
}
