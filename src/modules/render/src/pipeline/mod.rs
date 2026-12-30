//! Default forward render pipeline.
//!
//! The pipeline is assembled from the same RenderGraph primitives used by
//! custom renderers: an external presentable color target, a transient depth
//! buffer, a forward graphics pass, and a final present transition. Device
//! capability selection chooses the low-end single-pass path or the standard
//! depth-prepass path; both share the same forward pass contract so material
//! and draw submission code does not branch on the selected variant.

mod atmosphere;
mod batching;
mod cloud;
mod environment;
mod lighting;
mod scene;
mod scene_bindings;

pub use atmosphere::{
    ATMOSPHERE_SKY_VIEW_ASSET_ID, ATMOSPHERE_SKY_VIEW_HEIGHT, ATMOSPHERE_SKY_VIEW_WIDTH,
    ATMOSPHERE_TRANSMITTANCE_ASSET_ID, ATMOSPHERE_TRANSMITTANCE_HEIGHT,
    ATMOSPHERE_TRANSMITTANCE_WIDTH, AtmosphereParameters, SKY_VIEW_CACHE_CAPACITY,
    SKY_VIEW_ELEVATION_STEP_DEGREES, SKY_VIEW_REBAKE_INTERVAL_MS, SkyViewDecision, SkyViewEntry,
    SkyViewKey, SkyViewLutCache, sky_irradiance, sky_view_texture, sun_direction_from_angles,
    sun_elevation_degrees, sun_transmittance, transmittance_texture,
};
pub use cloud::{
    CLOUD_DETAIL_ATLAS_HEIGHT, CLOUD_DETAIL_ATLAS_TILES_X, CLOUD_DETAIL_ATLAS_TILES_Y,
    CLOUD_DETAIL_ATLAS_WIDTH, CLOUD_DETAIL_NOISE_ASSET_ID, CLOUD_DETAIL_NOISE_SIZE,
    CLOUD_SCATTER_LUT_ASSET_ID, CLOUD_SCATTER_LUT_SIZE, CLOUD_SCATTER_MAX_OPTICAL_DEPTH,
    CLOUD_SHAPE_ATLAS_SIZE, CLOUD_SHAPE_ATLAS_TILES, CLOUD_SHAPE_NOISE_ASSET_ID,
    CLOUD_SHAPE_NOISE_SIZE, CLOUD_WEATHER_ASSET_ID, CLOUD_WEATHER_SIZE, detail_noise_texture,
    scatter_lut_texture, scatter_lut_value, shape_noise_texture, weather_texture,
};
pub use environment::{
    SKY_PREFILTER_PUSH_BYTES, SKY_PREFILTER_SAMPLER_BINDING, SKY_PREFILTER_TEXTURE_BINDING,
    SkyEnvironment, SkyEnvironmentCapture, SkyEnvironmentDesc,
};
pub use lighting::{
    CsmSettings, FORWARD_CLUSTER_BUILD_PUSH_BYTES, FORWARD_CLUSTER_DEPTH_SLICES,
    FORWARD_CLUSTER_TILE_SIZE, FORWARD_CSM_MAX_CASCADES, FORWARD_DEFAULT_SCENE_INSTANCE_CAPACITY,
    FORWARD_INDIRECT_COMMAND_BYTES, FORWARD_LOW_END_SCENE_INSTANCE_CAPACITY,
    FORWARD_MAX_CLUSTER_LIGHT_INDICES, FORWARD_MAX_CLUSTERS, FORWARD_MAX_POINT_LIGHTS,
    FORWARD_MAX_POINT_SHADOWS, FORWARD_MAX_SCENE_INSTANCE_CAPACITY, FORWARD_MAX_SCENE_INSTANCES,
    FORWARD_POINT_SHADOW_DATA_BYTES, FORWARD_POINT_SHADOW_ENTRY_BYTES, FORWARD_SHADOW_ATLAS_WIDTH,
    FORWARD_SHADOW_CASCADE_COUNT, FORWARD_SHADOW_DATA_BYTES, FORWARD_SHADOW_MAP_SIZE,
    FORWARD_SHADOW_PUSH_BYTES, FORWARD_VISIBILITY_CULL_PUSH_BYTES, RenderCapacityStats,
    clamp_scene_instance_capacity,
};
pub use scene::{
    BLOOM_DETAIL_SAMPLER_BINDING, BLOOM_DETAIL_TEXTURE_BINDING, BLOOM_SOURCE_SAMPLER_BINDING,
    BLOOM_SOURCE_TEXTURE_BINDING, BloomParameters, CLOUD_PARAMS_BLOCK, CloudParameters,
    FORWARD_SCENE_FRAME_VIEW_SLOTS, FORWARD_SCENE_PUSH_BYTES, FXAA_PUSH_BYTES,
    FXAA_SAMPLER_BINDING, FXAA_TEXTURE_BINDING, ForwardSceneRenderer, GpuMesh,
    MOTION_VECTOR_PARAMS_BLOCK, PRESENT_BLIT_SAMPLER_BINDING, PRESENT_BLIT_TEXTURE_BINDING,
    PointShadowSettings, SKY_PARAMS_BLOCK, SSAO_BLUR_SOURCE_SAMPLER_BINDING,
    SSAO_BLUR_SOURCE_TEXTURE_BINDING, SSAO_DEPTH_SAMPLER_BINDING, SSAO_DEPTH_TEXTURE_BINDING,
    SceneRendererError, SkyAtmosphereBinding, SkyParameters, SsaoParameters, SubmissionStats,
    TAA_HISTORY_SAMPLER_BINDING, TAA_HISTORY_TEXTURE_BINDING, TAA_MOTION_SAMPLER_BINDING,
    TAA_MOTION_TEXTURE_BINDING, TAA_PUSH_BYTES, TAA_SCENE_SAMPLER_BINDING,
    TAA_SCENE_TEXTURE_BINDING, TONEMAP_PUSH_BYTES, TONEMAP_SAMPLER_BINDING,
    TONEMAP_TEXTURE_BINDING, TaaSettings,
};
pub use scene_bindings::{
    ClusterBuildBindings, FrameViewFieldOffsets, FrameViewLayout,
    SCENE_CLUSTER_LIGHT_INDICES_BINDING, SCENE_CLUSTERS_BINDING, SCENE_ENVIRONMENT_MAP_BINDING,
    SCENE_ENVIRONMENT_SAMPLER_BINDING, SCENE_FRAME_VIEW_BLOCK, SCENE_INDIRECT_COMMANDS_BINDING,
    SCENE_POINT_LIGHTS_BINDING, SCENE_POINT_SHADOW_DATA_BINDING, SCENE_POINT_SHADOW_MAP_BINDING,
    SCENE_POINT_SHADOW_SAMPLER_BINDING, SCENE_SCENE_INSTANCES_BINDING, SCENE_SHADOW_DATA_BINDING,
    SCENE_SHADOW_MAP_BINDING, SCENE_SHADOW_SAMPLER_BINDING, SCENE_SSAO_MAP_BINDING,
    SCENE_SSAO_SAMPLER_BINDING, SceneBindingError, SceneBindingLayout, SceneBindingNames,
    SceneEnvironmentBindings, ScenePointShadowBindings, SceneSamplerBinding, SceneShadowBindings,
    SceneSsaoBindings, SceneStorageBinding, SceneTextureBinding, VisibilityCullBindings,
};

use resonate_rhi::{Device, DeviceCaps, TextureFormat};

use crate::graph::{
    AttachmentLoadOp, AttachmentStoreOp, ExecutionPlan, GraphCompileOptions, GraphError, PassDesc,
    PassId, PassKind, RenderGraph, ResolutionPlan, ResourceAccess, ResourceDesc, ResourceId,
    ResourceKind, ResourceLifetime, ResourceState, SizeExpr, ViewportExtent,
};

/// Semantic quality tier used by the default forward pipeline selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ForwardQuality {
    Low,
    Main,
    High,
}

impl ForwardQuality {
    /// Select the forward topology for a quality tier.
    ///
    /// Low-end devices use the single-pass fallback; main/high tiers use the
    /// depth-prepass path. Capability-gated forward+ cluster variants extend
    /// this selector without changing the material or draw contract.
    pub const fn path(self) -> ForwardPath {
        match self {
            Self::Low => ForwardPath::SinglePass,
            Self::Main | Self::High => ForwardPath::DepthPrepass,
        }
    }
}

/// Forward pipeline depth topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ForwardPath {
    /// One graphics pass with color + depth attachments (low-end fallback).
    SinglePass,
    /// Separate depth-prepass and color forward passes sharing one depth buffer.
    DepthPrepass,
}

/// Color output path of the default forward pipeline.
///
/// The variant is a static pipeline property: it decides the scene-color
/// format, whether a tonemap pass exists, and which forward fragment shader the
/// scene renderer must bind. Modelling it explicitly keeps tone mapping exactly
/// once on every path, instead of deriving it from capability fallbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorPipeline {
    /// Half-float HDR scene color resolved by a separate exposure/tonemap pass.
    Hdr,
    /// LDR scene color written by the forward shader, which applies exposure
    /// and the PBR Neutral curve inline. No HDR target and no tonemap pass, so
    /// HDR post-processing (bloom, auto exposure) is unavailable by design.
    LdrTonemapped,
    /// Lowest tier: the forward shader writes LDR scene color without tone
    /// mapping, so highlights clip at the target range. Only selectable
    /// explicitly; it must never be confused with [`Self::LdrTonemapped`].
    LdrDirect,
}

/// Configuration for the default forward pipeline graph.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ForwardPipelineConfig {
    pub color_format: TextureFormat,
    pub depth_format: TextureFormat,
    pub path: ForwardPath,
    pub depth_clear: bool,
    pub cluster_build_compute: bool,
    pub visibility_cull: bool,
    pub directional_shadow: bool,
    pub present_blit: bool,
    pub color_pipeline: ColorPipeline,
    pub fxaa: bool,
    pub taa: bool,
    pub sky: bool,
    pub clouds: bool,
    /// Enable the HDR volumetric cloud march/composite pair instead of the
    /// layered sky-shader cloud fallback. Only effective with `clouds`, HDR
    /// scene color and the depth-prepass topology.
    pub volumetric_clouds: bool,
    pub ssao: bool,
    pub bloom: bool,
    pub point_shadows: bool,
    /// Number of point lights that receive a shadow atlas slot (1..=4).
    pub point_shadow_max_lights: u32,
    /// Square face size of the point-shadow atlas (128 or 256).
    pub point_shadow_face_resolution: u32,
    /// Directional cascade shadow-map settings.
    pub csm: CsmSettings,
}

/// Scene-color format used by the HDR forward variant.
pub const FORWARD_HDR_SCENE_COLOR_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// Edge length of the low-resolution cloud shadow map.
///
/// The map covers a fixed world-space region around the camera. 128 texels keep
/// the projection soft enough to hide the resolution while staying negligible
/// for every device tier.
pub const FORWARD_CLOUD_SHADOW_SIZE: u32 = 128;

/// Format of the half-resolution SSAO generation and blur targets.
pub const FORWARD_SSAO_FORMAT: TextureFormat = TextureFormat::R8Unorm;

/// Byte size of the SSAO generation push constant block: the projected
/// perspective terms plus one screen/shading parameter vector per `float4`.
pub const FORWARD_SSAO_PUSH_BYTES: u32 = 64;

/// Byte size of the depth-aware SSAO blur push constant block.
pub const FORWARD_SSAO_BLUR_PUSH_BYTES: u32 = 64;

/// Format of the HDR bloom mip chain and composite targets.
pub const FORWARD_BLOOM_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// Format of the motion-vector prepass target (previous UV minus current UV).
pub const FORWARD_MOTION_VECTOR_FORMAT: TextureFormat = TextureFormat::Rg16Float;

/// Format of the half-resolution volumetric cloud history/output targets.
pub const FORWARD_CLOUD_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// Byte size of each bloom pass push constant block.
pub const FORWARD_BLOOM_PUSH_BYTES: u32 = 64;

impl ForwardPipelineConfig {
    pub const fn new(color_format: TextureFormat, depth_format: TextureFormat) -> Self {
        Self {
            color_format,
            depth_format,
            path: ForwardPath::DepthPrepass,
            depth_clear: true,
            cluster_build_compute: false,
            visibility_cull: false,
            directional_shadow: false,
            present_blit: false,
            color_pipeline: ColorPipeline::LdrDirect,
            fxaa: false,
            taa: false,
            sky: false,
            clouds: false,
            volumetric_clouds: false,
            ssao: false,
            bloom: false,
            point_shadows: false,
            point_shadow_max_lights: 2,
            point_shadow_face_resolution: 256,
            csm: CsmSettings::for_quality(ForwardQuality::Low),
        }
    }

    pub const fn for_quality(
        color_format: TextureFormat,
        depth_format: TextureFormat,
        quality: ForwardQuality,
    ) -> Self {
        Self {
            color_format,
            depth_format,
            path: quality.path(),
            depth_clear: true,
            cluster_build_compute: false,
            visibility_cull: false,
            directional_shadow: false,
            present_blit: false,
            color_pipeline: ColorPipeline::LdrDirect,
            fxaa: false,
            taa: false,
            sky: false,
            clouds: false,
            volumetric_clouds: false,
            ssao: false,
            bloom: false,
            point_shadows: false,
            point_shadow_max_lights: 2,
            point_shadow_face_resolution: 256,
            csm: CsmSettings::for_quality(quality),
        }
    }

    pub const fn with_path(mut self, path: ForwardPath) -> Self {
        self.path = path;
        self
    }

    /// Insert the optional GPU cluster-build compute pass before graphics.
    pub const fn with_cluster_build_compute(mut self, enabled: bool) -> Self {
        self.cluster_build_compute = enabled;
        self
    }

    /// Insert the optional GPU visibility-cull compute pass before graphics.
    pub const fn with_visibility_cull(mut self, enabled: bool) -> Self {
        self.visibility_cull = enabled;
        self
    }

    /// Insert the optional directional CSM shadow depth pass before graphics.
    pub const fn with_directional_shadow(mut self, enabled: bool) -> Self {
        self.directional_shadow = enabled;
        self
    }

    /// Render the scene into an internal viewport-sized color target and add
    /// a fullscreen sampled blit pass into the external present target. This
    /// keeps the present target at display resolution while the viewport
    /// resolution can be scaled independently.
    pub const fn with_present_blit(mut self, enabled: bool) -> Self {
        self.present_blit = enabled;
        self
    }

    /// Select the color output path. See [`ColorPipeline`] for the exact
    /// transform each variant applies.
    pub const fn with_color_pipeline(mut self, color_pipeline: ColorPipeline) -> Self {
        self.color_pipeline = color_pipeline;
        self
    }

    /// Compatibility shim for the previous boolean switch: `true` selects the
    /// HDR resolve path and `false` the explicit direct-LDR path.
    pub const fn with_hdr_tonemap(mut self, enabled: bool) -> Self {
        self.color_pipeline = if enabled {
            ColorPipeline::Hdr
        } else {
            ColorPipeline::LdrDirect
        };
        self
    }

    /// Whether the pipeline renders into half-float HDR scene color and needs
    /// the separate exposure/tonemap resolve pass.
    pub const fn is_hdr(&self) -> bool {
        matches!(self.color_pipeline, ColorPipeline::Hdr)
    }

    /// Insert the LDR post-process FXAA pass between the LDR scene color and
    /// the present (or present blit) pass. FXAA runs at render resolution, so
    /// a scaled render target is antialiased before it is upsampled.
    pub const fn with_fxaa(mut self, enabled: bool) -> Self {
        self.fxaa = enabled;
        self
    }

    /// Insert the motion-vector prepass and temporal AA pass on the HDR
    /// depth-prepass path. Requests on the single-pass or LDR path are dropped
    /// by [`ForwardPipeline::build`].
    pub const fn with_taa(mut self, enabled: bool) -> Self {
        self.taa = enabled;
        self
    }

    /// Override the directional cascade shadow-map configuration.
    pub const fn with_csm_settings(mut self, csm: CsmSettings) -> Self {
        self.csm = csm;
        self
    }

    /// Insert a fullscreen procedural-sky pass before the forward color pass.
    /// The sky clears the scene color target and the forward pass then loads it,
    /// so geometry draws over the sky instead of overwriting it.
    pub const fn with_sky(mut self, enabled: bool) -> Self {
        self.sky = enabled;
        self
    }

    /// Insert the low-resolution cloud shadow map pass and let the forward
    /// pass sample it. The map multiplies the directional light shadow; it
    /// never replaces the CSM atlas.
    pub const fn with_clouds(mut self, enabled: bool) -> Self {
        self.clouds = enabled;
        self
    }

    /// Insert the half-resolution volumetric cloud march and composite passes.
    /// They sample scene depth and HDR scene color, so the request is dropped
    /// unless clouds are enabled on the HDR depth-prepass topology.
    pub const fn with_volumetric_clouds(mut self, enabled: bool) -> Self {
        self.volumetric_clouds = enabled;
        self
    }

    /// Insert the half-resolution SSAO pair (AO generation and depth-aware
    /// blur) between the depth prepass and the forward color pass. SSAO reads
    /// the prepass depth, so the request is dropped on the single-pass path;
    /// [`ForwardPipeline::ssao_pass`] reports the effective state.
    pub const fn with_ssao(mut self, enabled: bool) -> Self {
        self.ssao = enabled;
        self
    }

    /// Insert the HDR bloom chain between the forward color pass and the
    /// exposure/tonemap resolve. Bloom needs half-float scene color, so the
    /// request is dropped on every LDR path; [`ForwardPipeline::bloom_pass`]
    /// reports the effective state.
    pub const fn with_bloom(mut self, enabled: bool) -> Self {
        self.bloom = enabled;
        self
    }

    /// Insert the point-light shadow atlas pass before the forward color pass.
    /// `max_lights` is clamped to 1..=4 and `face_resolution` snapshots to the
    /// supported 128 or 256 texel face size.
    pub const fn with_point_shadows(
        mut self,
        enabled: bool,
        max_lights: u32,
        face_resolution: u32,
    ) -> Self {
        self.point_shadows = enabled;
        self.point_shadow_max_lights = if max_lights < 1 {
            1
        } else if max_lights > 4 {
            4
        } else {
            max_lights
        };
        self.point_shadow_face_resolution = if face_resolution <= 128 { 128 } else { 256 };
        self
    }

    /// Pick a supported depth format from `caps`, preferring D32Float.
    pub fn preferred_depth_format(caps: &DeviceCaps) -> Option<TextureFormat> {
        [TextureFormat::D32Float, TextureFormat::D24UnormS8Uint]
            .into_iter()
            .find(|format| caps.format_features.get(*format).depth_stencil_attachment)
    }
}

/// Compiled default forward pipeline metadata.
#[derive(Debug)]
pub struct ForwardPipeline {
    graph: RenderGraph,
    present_resource: ResourceId,
    depth_resource: ResourceId,
    forward_pass: PassId,
    depth_prepass_pass: Option<PassId>,
    motion_vector_pass: Option<PassId>,
    motion_vector_resource: Option<ResourceId>,
    taa_pass: Option<PassId>,
    taa_history_resource: Option<ResourceId>,
    taa_output_resource: Option<ResourceId>,
    cluster_build_pass: Option<PassId>,
    visibility_cull_pass: Option<PassId>,
    shadow_pass: Option<PassId>,
    shadow_map_resource: Option<ResourceId>,
    cloud_shadow_pass: Option<PassId>,
    cloud_shadow_resource: Option<ResourceId>,
    cloud_march_pass: Option<PassId>,
    cloud_composite_pass: Option<PassId>,
    cloud_history_resource: Option<ResourceId>,
    cloud_output_resource: Option<ResourceId>,
    ssao_pass: Option<PassId>,
    ssao_blur_pass: Option<PassId>,
    ssao_raw_resource: Option<ResourceId>,
    ssao_resource: Option<ResourceId>,
    point_shadow_pass: Option<PassId>,
    point_shadow_atlas_resource: Option<ResourceId>,
    bloom_prefilter_pass: Option<PassId>,
    bloom_down_passes: [Option<PassId>; 2],
    bloom_up_passes: [Option<PassId>; 2],
    bloom_composite_pass: Option<PassId>,
    bloom_mip_resources: [Option<ResourceId>; 3],
    bloom_up_resources: [Option<ResourceId>; 2],
    bloom_composite_resource: Option<ResourceId>,
    sky_pass: Option<PassId>,
    hdr_scene_color_resource: Option<ResourceId>,
    scene_color_resource: Option<ResourceId>,
    tonemap_pass: Option<PassId>,
    fxaa_pass: Option<PassId>,
    fxaa_color_resource: Option<ResourceId>,
    present_blit_pass: Option<PassId>,
    path: ForwardPath,
    config: ForwardPipelineConfig,
}

impl ForwardPipeline {
    pub fn build(mut config: ForwardPipelineConfig) -> Result<Self, GraphError> {
        if config.color_format.is_depth_stencil() {
            return Err(GraphError::InvalidResource(format!(
                "forward pipeline color format {:?} is a depth/stencil format",
                config.color_format
            )));
        }
        if !config.depth_format.is_depth_stencil() {
            return Err(GraphError::InvalidResource(format!(
                "forward pipeline depth format {:?} is not a depth/stencil format",
                config.depth_format
            )));
        }
        // SSAO samples the depth-prepass result, so it only exists on the
        // depth-prepass path. Dropping the request here keeps every downstream
        // accessor consistent with the actual topology.
        config.ssao &= matches!(config.path, ForwardPath::DepthPrepass);
        // Bloom resolves half-float scene color before tone mapping, so it only
        // exists on the HDR path. LDR requests degrade to no bloom.
        config.bloom &= config.is_hdr();
        // TAA consumes HDR scene color and prepass depth, so it only exists on
        // the HDR depth-prepass topology.
        config.taa &= config.is_hdr() && matches!(config.path, ForwardPath::DepthPrepass);
        // Volumetric clouds read scene depth and composite into HDR scene
        // color, so they share the same topology constraint as TAA and also
        // require the cloud shadow/resource pair to be enabled.
        config.volumetric_clouds &=
            config.clouds && config.is_hdr() && matches!(config.path, ForwardPath::DepthPrepass);
        config.csm = config.csm.normalized();
        config.point_shadow_max_lights = config.point_shadow_max_lights.clamp(1, 4);
        config.point_shadow_face_resolution = if config.point_shadow_face_resolution <= 128 {
            128
        } else {
            256
        };
        let mut graph = RenderGraph::new();
        let present_resource = graph.create_resource(
            ResourceDesc::new(
                "forward.present",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(if config.present_blit {
                SizeExpr::Unspecified
            } else {
                SizeExpr::ViewportScale {
                    numerator: 1,
                    denominator: 1,
                }
            })
            .with_formats([config.color_format])
            .with_initial_state(ResourceState::Present),
        )?;
        let hdr_scene_color_resource = if config.is_hdr() {
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        "forward.scene-color",
                        ResourceKind::Texture2D,
                        ResourceLifetime::External,
                    )
                    .with_size(SizeExpr::ViewportScale {
                        numerator: 1,
                        denominator: 1,
                    })
                    .with_formats([FORWARD_HDR_SCENE_COLOR_FORMAT]),
                )?,
            )
        } else {
            None
        };
        let ldr_intermediate = config.present_blit || config.fxaa;
        let scene_color_resource = if ldr_intermediate {
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        if config.is_hdr() {
                            "forward.ldr-scene-color"
                        } else {
                            "forward.scene-color"
                        },
                        ResourceKind::Texture2D,
                        ResourceLifetime::External,
                    )
                    .with_size(SizeExpr::ViewportScale {
                        numerator: 1,
                        denominator: 1,
                    })
                    .with_formats([config.color_format]),
                )?,
            )
        } else {
            None
        };
        // The present blit samples the FXAA result instead of the LDR scene
        // color, so FXAA needs its own antialiased target at render resolution.
        let fxaa_color_resource = if config.fxaa && config.present_blit {
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        "forward.fxaa-color",
                        ResourceKind::Texture2D,
                        ResourceLifetime::External,
                    )
                    .with_size(SizeExpr::ViewportScale {
                        numerator: 1,
                        denominator: 1,
                    })
                    .with_formats([config.color_format]),
                )?,
            )
        } else {
            None
        };
        let fxaa_target = fxaa_color_resource.unwrap_or(present_resource);
        let color_target = hdr_scene_color_resource
            .or(scene_color_resource)
            .unwrap_or(present_resource);
        let depth_resource = graph.create_resource(
            ResourceDesc::new(
                "forward.depth",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([config.depth_format]),
        )?;
        // Half-resolution screen-space ambient occlusion. Both targets are
        // transient: the executor creates them at the scaled extent, the AO
        // generation writes the raw result, the blur pass downsamples it with a
        // depth-aware kernel, and the forward pass samples the blurred target.
        let (ssao_raw_resource, ssao_resource) = if config.ssao {
            let raw = graph.create_resource(
                ResourceDesc::new(
                    "forward.ssao-raw",
                    ResourceKind::Texture2D,
                    ResourceLifetime::Transient,
                )
                .with_size(SizeExpr::ViewportScale {
                    numerator: 1,
                    denominator: 2,
                })
                .with_formats([FORWARD_SSAO_FORMAT]),
            )?;
            let ao = graph.create_resource(
                ResourceDesc::new(
                    "forward.ssao",
                    ResourceKind::Texture2D,
                    ResourceLifetime::Transient,
                )
                .with_size(SizeExpr::ViewportScale {
                    numerator: 1,
                    denominator: 2,
                })
                .with_formats([FORWARD_SSAO_FORMAT]),
            )?;
            (Some(raw), Some(ao))
        } else {
            (None, None)
        };
        // Point-light shadow atlas: every selected light occupies a 3x2 block
        // of square depth tiles, so the atlas stacks `max_lights` blocks.
        let point_shadow_atlas_resource = if config.point_shadows {
            let face = config.point_shadow_face_resolution;
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        "forward.point-shadow-atlas",
                        ResourceKind::Texture2D,
                        ResourceLifetime::Transient,
                    )
                    .with_size(SizeExpr::FixedExtent {
                        width: face * 3,
                        height: face * 2 * config.point_shadow_max_lights,
                        depth: 1,
                    })
                    .with_formats([config.depth_format]),
                )?,
            )
        } else {
            None
        };
        // Motion-vector prepass and TAA history/output targets. The history
        // texture is supplied externally and alternates roles with the TAA
        // output between frames, so their declared initial states match the
        // layout each texture holds at the start of a frame.
        let motion_vector_resource = if config.taa {
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        "forward.motion-vectors",
                        ResourceKind::Texture2D,
                        ResourceLifetime::Transient,
                    )
                    .with_size(SizeExpr::ViewportScale {
                        numerator: 1,
                        denominator: 1,
                    })
                    .with_formats([FORWARD_MOTION_VECTOR_FORMAT]),
                )?,
            )
        } else {
            None
        };
        let (taa_history_resource, taa_output_resource) = if config.taa {
            let history = graph.create_resource(
                ResourceDesc::new(
                    "forward.taa-history",
                    ResourceKind::Texture2D,
                    ResourceLifetime::External,
                )
                .with_size(SizeExpr::ViewportScale {
                    numerator: 1,
                    denominator: 1,
                })
                .with_formats([FORWARD_HDR_SCENE_COLOR_FORMAT])
                .with_initial_state(ResourceState::ColorAttachment),
            )?;
            let output = graph.create_resource(
                ResourceDesc::new(
                    "forward.taa-output",
                    ResourceKind::Texture2D,
                    ResourceLifetime::External,
                )
                .with_size(SizeExpr::ViewportScale {
                    numerator: 1,
                    denominator: 1,
                })
                .with_formats([FORWARD_HDR_SCENE_COLOR_FORMAT])
                .with_initial_state(ResourceState::SampledRead),
            )?;
            (Some(history), Some(output))
        } else {
            (None, None)
        };
        // Half-resolution volumetric cloud ping-pong targets. The history
        // texture is supplied externally and alternates roles with the cloud
        // output between frames, mirroring the TAA history convention.
        let (cloud_history_resource, cloud_output_resource) = if config.volumetric_clouds {
            let history = graph.create_resource(
                ResourceDesc::new(
                    "forward.cloud-history",
                    ResourceKind::Texture2D,
                    ResourceLifetime::External,
                )
                .with_size(SizeExpr::ViewportScale {
                    numerator: 1,
                    denominator: 2,
                })
                .with_formats([FORWARD_CLOUD_FORMAT])
                .with_initial_state(ResourceState::ColorAttachment),
            )?;
            let output = graph.create_resource(
                ResourceDesc::new(
                    "forward.cloud-output",
                    ResourceKind::Texture2D,
                    ResourceLifetime::External,
                )
                .with_size(SizeExpr::ViewportScale {
                    numerator: 1,
                    denominator: 2,
                })
                .with_formats([FORWARD_CLOUD_FORMAT])
                .with_initial_state(ResourceState::SampledRead),
            )?;
            (Some(history), Some(output))
        } else {
            (None, None)
        };
        // Three-level HDR bloom chain. `mip0/1/2` hold thresholded and
        // downsampled highlights; `up1/up0` accumulate the tent upsample; the
        // full-resolution composite replaces the tonemap source so the tonemap
        // still applies exposure exactly once.
        let mut bloom_mip_resources = [None; 3];
        let mut bloom_up_resources = [None; 2];
        let bloom_composite_resource = if config.bloom {
            for (index, denominator) in [2u32, 4, 8].into_iter().enumerate() {
                bloom_mip_resources[index] = Some(
                    graph.create_resource(
                        ResourceDesc::new(
                            format!("forward.bloom-mip{index}"),
                            ResourceKind::Texture2D,
                            ResourceLifetime::Transient,
                        )
                        .with_size(SizeExpr::ViewportScale {
                            numerator: 1,
                            denominator,
                        })
                        .with_formats([FORWARD_BLOOM_FORMAT]),
                    )?,
                );
            }
            for (index, denominator) in [4u32, 2].into_iter().enumerate() {
                bloom_up_resources[index] = Some(
                    graph.create_resource(
                        ResourceDesc::new(
                            format!("forward.bloom-up{index}"),
                            ResourceKind::Texture2D,
                            ResourceLifetime::Transient,
                        )
                        .with_size(SizeExpr::ViewportScale {
                            numerator: 1,
                            denominator,
                        })
                        .with_formats([FORWARD_BLOOM_FORMAT]),
                    )?,
                );
            }
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        "forward.bloom-composite",
                        ResourceKind::Texture2D,
                        ResourceLifetime::Transient,
                    )
                    .with_size(SizeExpr::ViewportScale {
                        numerator: 1,
                        denominator: 1,
                    })
                    .with_formats([FORWARD_BLOOM_FORMAT]),
                )?,
            )
        } else {
            None
        };
        let color_load = if config.sky {
            AttachmentLoadOp::Load
        } else {
            AttachmentLoadOp::Clear
        };
        let color_store = AttachmentStoreOp::Store;
        let visibility_cull_pass = if config.visibility_cull {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.visibility-cull", PassKind::Compute)
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        let cluster_build_pass = if config.cluster_build_compute {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.cluster-build", PassKind::Compute)
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        let shadow_map_resource = if config.directional_shadow {
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        "forward.shadow-map",
                        ResourceKind::Texture2D,
                        ResourceLifetime::External,
                    )
                    .with_size(SizeExpr::FixedExtent {
                        width: config.csm.atlas_width(),
                        height: config.csm.map_resolution,
                        depth: 1,
                    })
                    .with_formats([TextureFormat::D32Float]),
                )?,
            )
        } else {
            None
        };
        let shadow_pass = if let Some(shadow_map) = shadow_map_resource {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.shadow", PassKind::Graphics)
                        .write_with(
                            shadow_map,
                            ResourceAccess::DepthStencilAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        // The cloud shadow map is a low-resolution transmittance projection of
        // the same cloud layer the sky renders. It runs after the CSM pass and
        // before the forward color pass, which samples it as a second shadow
        // factor on the directional light only.
        let cloud_shadow_resource = if config.clouds {
            Some(
                graph.create_resource(
                    ResourceDesc::new(
                        "forward.cloud-shadow",
                        ResourceKind::Texture2D,
                        ResourceLifetime::External,
                    )
                    .with_size(SizeExpr::FixedExtent {
                        width: FORWARD_CLOUD_SHADOW_SIZE,
                        height: FORWARD_CLOUD_SHADOW_SIZE,
                        depth: 1,
                    })
                    .with_formats([TextureFormat::R8Unorm]),
                )?,
            )
        } else {
            None
        };
        let cloud_shadow_pass = if let Some(cloud_shadow) = cloud_shadow_resource {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.cloud-shadow", PassKind::Graphics)
                        .write_with(
                            cloud_shadow,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        // Point-light shadows render the selected lights' six faces into the
        // atlas before any pass samples it.
        let point_shadow_pass = if let Some(atlas) = point_shadow_atlas_resource {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.point-shadow", PassKind::Graphics)
                        .write_with(
                            atlas,
                            ResourceAccess::DepthStencilAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        // The sky pass clears the scene color that the forward color pass then
        // loads. It runs before geometry so opaque draws cover it, and it never
        // writes depth.
        let sky_pass = if config.sky {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.sky", PassKind::Graphics)
                        .write_with(
                            color_target,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        let (forward_pass, depth_prepass_pass, ssao_pass, ssao_blur_pass, motion_vector_pass) =
            match config.path {
                ForwardPath::SinglePass => {
                    let mut pass = PassDesc::new("forward.color", PassKind::Graphics)
                        .write_with(
                            color_target,
                            ResourceAccess::ColorAttachmentWrite {
                                load: color_load,
                                store: color_store,
                            },
                        )
                        .write_with(
                            depth_resource,
                            ResourceAccess::DepthStencilAttachmentWrite {
                                load: if config.depth_clear {
                                    AttachmentLoadOp::Clear
                                } else {
                                    AttachmentLoadOp::Load
                                },
                                store: AttachmentStoreOp::DontCare,
                            },
                        )
                        .never_merge()
                        .side_effect();
                    if let Some(shadow_map) = shadow_map_resource {
                        pass = pass.read_with(shadow_map, ResourceAccess::SampledRead);
                    }
                    if let Some(cloud_shadow) = cloud_shadow_resource {
                        pass = pass.read_with(cloud_shadow, ResourceAccess::SampledRead);
                    }
                    if let Some(ssao) = ssao_resource {
                        pass = pass.read_with(ssao, ResourceAccess::SampledRead);
                    }
                    if let Some(atlas) = point_shadow_atlas_resource {
                        pass = pass.read_with(atlas, ResourceAccess::SampledRead);
                    }
                    let forward_pass = graph.add_pass(pass)?;
                    (forward_pass, None, None, None, None)
                }
                ForwardPath::DepthPrepass => {
                    let depth_prepass_pass = graph.add_pass(
                        PassDesc::new("forward.depth-prepass", PassKind::Graphics)
                            .write_with(
                                depth_resource,
                                ResourceAccess::DepthStencilAttachmentWrite {
                                    load: if config.depth_clear {
                                        AttachmentLoadOp::Clear
                                    } else {
                                        AttachmentLoadOp::Load
                                    },
                                    store: AttachmentStoreOp::Store,
                                },
                            )
                            .never_merge()
                            .side_effect(),
                    )?;
                    let motion_vector_pass = if let Some(motion_vectors) = motion_vector_resource {
                        Some(
                            graph.add_pass(
                                PassDesc::new("forward.motion-vectors", PassKind::Graphics)
                                    .write_with(
                                        motion_vectors,
                                        ResourceAccess::ColorAttachmentWrite {
                                            load: AttachmentLoadOp::Clear,
                                            store: AttachmentStoreOp::Store,
                                        },
                                    )
                                    .write_with(
                                        depth_resource,
                                        ResourceAccess::DepthStencilAttachmentWrite {
                                            load: AttachmentLoadOp::Load,
                                            store: AttachmentStoreOp::Store,
                                        },
                                    )
                                    .never_merge()
                                    .side_effect(),
                            )?,
                        )
                    } else {
                        None
                    };
                    // AO generation and blur run while the full-resolution depth is
                    // still the most recent content of the depth attachment. Both
                    // sample depth, which the graph transitions from the attachment
                    // layout to shader-read and back for the forward pass.
                    let (ssao_pass, ssao_blur_pass) =
                        if let (Some(raw), Some(ao)) = (ssao_raw_resource, ssao_resource) {
                            let generation = graph.add_pass(
                                PassDesc::new("forward.ssao", PassKind::Graphics)
                                    .read_with(depth_resource, ResourceAccess::SampledRead)
                                    .write_with(
                                        raw,
                                        ResourceAccess::ColorAttachmentWrite {
                                            load: AttachmentLoadOp::Clear,
                                            store: AttachmentStoreOp::Store,
                                        },
                                    )
                                    .never_merge()
                                    .side_effect(),
                            )?;
                            let blur = graph.add_pass(
                                PassDesc::new("forward.ssao-blur", PassKind::Graphics)
                                    .read_with(raw, ResourceAccess::SampledRead)
                                    .read_with(depth_resource, ResourceAccess::SampledRead)
                                    .write_with(
                                        ao,
                                        ResourceAccess::ColorAttachmentWrite {
                                            load: AttachmentLoadOp::Clear,
                                            store: AttachmentStoreOp::Store,
                                        },
                                    )
                                    .never_merge()
                                    .side_effect(),
                            )?;
                            (Some(generation), Some(blur))
                        } else {
                            (None, None)
                        };
                    let mut pass = PassDesc::new("forward.color", PassKind::Graphics)
                        .write_with(
                            color_target,
                            ResourceAccess::ColorAttachmentWrite {
                                load: color_load,
                                store: color_store,
                            },
                        )
                        .write_with(
                            depth_resource,
                            ResourceAccess::DepthStencilAttachmentWrite {
                                load: AttachmentLoadOp::Load,
                                store: if config.volumetric_clouds {
                                    AttachmentStoreOp::Store
                                } else {
                                    AttachmentStoreOp::DontCare
                                },
                            },
                        )
                        .never_merge()
                        .side_effect();
                    if let Some(shadow_map) = shadow_map_resource {
                        pass = pass.read_with(shadow_map, ResourceAccess::SampledRead);
                    }
                    if let Some(cloud_shadow) = cloud_shadow_resource {
                        pass = pass.read_with(cloud_shadow, ResourceAccess::SampledRead);
                    }
                    if let Some(ssao) = ssao_resource {
                        pass = pass.read_with(ssao, ResourceAccess::SampledRead);
                    }
                    if let Some(atlas) = point_shadow_atlas_resource {
                        pass = pass.read_with(atlas, ResourceAccess::SampledRead);
                    }
                    let forward_pass = graph.add_pass(pass)?;
                    (
                        forward_pass,
                        Some(depth_prepass_pass),
                        ssao_pass,
                        ssao_blur_pass,
                        motion_vector_pass,
                    )
                }
            };
        let (cloud_march_pass, cloud_composite_pass) =
            if let (Some(history), Some(output), Some(hdr_scene_color)) = (
                cloud_history_resource,
                cloud_output_resource,
                hdr_scene_color_resource,
            ) {
                let march = graph.add_pass(
                    PassDesc::new("forward.cloud-march", PassKind::Graphics)
                        .read_with(depth_resource, ResourceAccess::SampledRead)
                        .read_with(history, ResourceAccess::SampledRead)
                        .write_with(
                            output,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?;
                let composite = graph.add_pass(
                    PassDesc::new("forward.cloud-composite", PassKind::Graphics)
                        .read_with(output, ResourceAccess::SampledRead)
                        .read_with(depth_resource, ResourceAccess::SampledRead)
                        .write_with(
                            hdr_scene_color,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Load,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?;
                (Some(march), Some(composite))
            } else {
                (None, None)
            };
        let post_color_source = taa_output_resource.or(hdr_scene_color_resource);
        let taa_pass =
            if let (Some(history), Some(output), Some(motion_vectors), Some(scene_color)) = (
                taa_history_resource,
                taa_output_resource,
                motion_vector_resource,
                hdr_scene_color_resource,
            ) {
                Some(
                    graph.add_pass(
                        PassDesc::new("forward.taa", PassKind::Graphics)
                            .read_with(scene_color, ResourceAccess::SampledRead)
                            .read_with(motion_vectors, ResourceAccess::SampledRead)
                            .read_with(history, ResourceAccess::SampledRead)
                            .write_with(
                                output,
                                ResourceAccess::ColorAttachmentWrite {
                                    load: AttachmentLoadOp::Clear,
                                    store: AttachmentStoreOp::Store,
                                },
                            )
                            .never_merge()
                            .side_effect(),
                    )?,
                )
            } else {
                None
            };
        let (bloom_prefilter_pass, bloom_down_passes, bloom_up_passes, bloom_composite_pass) =
            if let (
                Some(mip0),
                Some(mip1),
                Some(mip2),
                Some(up_quarter),
                Some(up_half),
                Some(composite),
                Some(hdr_scene_color),
            ) = (
                bloom_mip_resources[0],
                bloom_mip_resources[1],
                bloom_mip_resources[2],
                bloom_up_resources[0],
                bloom_up_resources[1],
                bloom_composite_resource,
                post_color_source,
            ) {
                let prefilter = graph.add_pass(
                    PassDesc::new("forward.bloom-prefilter", PassKind::Graphics)
                        .read_with(hdr_scene_color, ResourceAccess::SampledRead)
                        .write_with(
                            mip0,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?;
                let down0 = graph.add_pass(
                    PassDesc::new("forward.bloom-down-0", PassKind::Graphics)
                        .read_with(mip0, ResourceAccess::SampledRead)
                        .write_with(
                            mip1,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?;
                let down1 = graph.add_pass(
                    PassDesc::new("forward.bloom-down-1", PassKind::Graphics)
                        .read_with(mip1, ResourceAccess::SampledRead)
                        .write_with(
                            mip2,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?;
                let up1 = graph.add_pass(
                    PassDesc::new("forward.bloom-up-1", PassKind::Graphics)
                        .read_with(mip2, ResourceAccess::SampledRead)
                        .read_with(mip1, ResourceAccess::SampledRead)
                        .write_with(
                            up_quarter,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?;
                let up0 = graph.add_pass(
                    PassDesc::new("forward.bloom-up-0", PassKind::Graphics)
                        .read_with(up_quarter, ResourceAccess::SampledRead)
                        .read_with(mip0, ResourceAccess::SampledRead)
                        .write_with(
                            up_half,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?;
                let composite_pass = graph.add_pass(
                    PassDesc::new("forward.bloom-composite", PassKind::Graphics)
                        .read_with(hdr_scene_color, ResourceAccess::SampledRead)
                        .read_with(up_half, ResourceAccess::SampledRead)
                        .write_with(
                            composite,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?;
                (
                    Some(prefilter),
                    [Some(down0), Some(down1)],
                    [Some(up1), Some(up0)],
                    Some(composite_pass),
                )
            } else {
                (None, [None, None], [None, None], None)
            };
        let tonemap_pass = if let Some(scene_source) = post_color_source {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.tonemap", PassKind::Graphics)
                        .read_with(
                            bloom_composite_resource.unwrap_or(scene_source),
                            ResourceAccess::SampledRead,
                        )
                        .write_with(
                            scene_color_resource.unwrap_or(present_resource),
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        let fxaa_pass = if let Some(ldr_scene_color) = scene_color_resource.filter(|_| config.fxaa)
        {
            Some(
                graph.add_pass(
                    PassDesc::new("forward.fxaa", PassKind::Graphics)
                        .read_with(ldr_scene_color, ResourceAccess::SampledRead)
                        .write_with(
                            fxaa_target,
                            ResourceAccess::ColorAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )?,
            )
        } else {
            None
        };
        let present_blit_pass =
            if let Some(scene_color) = scene_color_resource.filter(|_| config.present_blit) {
                let blit_source = if config.fxaa {
                    fxaa_target
                } else {
                    scene_color
                };
                Some(
                    graph.add_pass(
                        PassDesc::new("forward.present-blit", PassKind::Graphics)
                            .read_with(blit_source, ResourceAccess::SampledRead)
                            .write_with(
                                present_resource,
                                ResourceAccess::ColorAttachmentWrite {
                                    load: AttachmentLoadOp::Clear,
                                    store: AttachmentStoreOp::Store,
                                },
                            )
                            .never_merge()
                            .side_effect(),
                    )?,
                )
            } else {
                None
            };
        Self::finish(
            graph,
            config,
            present_resource,
            depth_resource,
            forward_pass,
            depth_prepass_pass,
            motion_vector_pass,
            motion_vector_resource,
            taa_pass,
            taa_history_resource,
            taa_output_resource,
            cluster_build_pass,
            visibility_cull_pass,
            shadow_pass,
            shadow_map_resource,
            cloud_shadow_pass,
            cloud_shadow_resource,
            cloud_march_pass,
            cloud_composite_pass,
            cloud_history_resource,
            cloud_output_resource,
            ssao_pass,
            ssao_blur_pass,
            ssao_raw_resource,
            ssao_resource,
            point_shadow_pass,
            point_shadow_atlas_resource,
            bloom_prefilter_pass,
            bloom_down_passes,
            bloom_up_passes,
            bloom_composite_pass,
            bloom_mip_resources,
            bloom_up_resources,
            bloom_composite_resource,
            sky_pass,
            hdr_scene_color_resource,
            scene_color_resource,
            tonemap_pass,
            fxaa_pass,
            fxaa_color_resource,
            present_blit_pass,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        graph: RenderGraph,
        config: ForwardPipelineConfig,
        present_resource: ResourceId,
        depth_resource: ResourceId,
        forward_pass: PassId,
        depth_prepass_pass: Option<PassId>,
        motion_vector_pass: Option<PassId>,
        motion_vector_resource: Option<ResourceId>,
        taa_pass: Option<PassId>,
        taa_history_resource: Option<ResourceId>,
        taa_output_resource: Option<ResourceId>,
        cluster_build_pass: Option<PassId>,
        visibility_cull_pass: Option<PassId>,
        shadow_pass: Option<PassId>,
        shadow_map_resource: Option<ResourceId>,
        cloud_shadow_pass: Option<PassId>,
        cloud_shadow_resource: Option<ResourceId>,
        cloud_march_pass: Option<PassId>,
        cloud_composite_pass: Option<PassId>,
        cloud_history_resource: Option<ResourceId>,
        cloud_output_resource: Option<ResourceId>,
        ssao_pass: Option<PassId>,
        ssao_blur_pass: Option<PassId>,
        ssao_raw_resource: Option<ResourceId>,
        ssao_resource: Option<ResourceId>,
        point_shadow_pass: Option<PassId>,
        point_shadow_atlas_resource: Option<ResourceId>,
        bloom_prefilter_pass: Option<PassId>,
        bloom_down_passes: [Option<PassId>; 2],
        bloom_up_passes: [Option<PassId>; 2],
        bloom_composite_pass: Option<PassId>,
        bloom_mip_resources: [Option<ResourceId>; 3],
        bloom_up_resources: [Option<ResourceId>; 2],
        bloom_composite_resource: Option<ResourceId>,
        sky_pass: Option<PassId>,
        hdr_scene_color_resource: Option<ResourceId>,
        scene_color_resource: Option<ResourceId>,
        tonemap_pass: Option<PassId>,
        fxaa_pass: Option<PassId>,
        fxaa_color_resource: Option<ResourceId>,
        present_blit_pass: Option<PassId>,
    ) -> Result<Self, GraphError> {
        let mut graph = graph;
        graph.add_pass(
            PassDesc::new("forward.present-transition", PassKind::Transfer)
                .read_with(present_resource, ResourceAccess::Present)
                .side_effect(),
        )?;
        Ok(Self {
            graph,
            present_resource,
            depth_resource,
            forward_pass,
            depth_prepass_pass,
            motion_vector_pass,
            motion_vector_resource,
            taa_pass,
            taa_history_resource,
            taa_output_resource,
            cluster_build_pass,
            visibility_cull_pass,
            shadow_pass,
            shadow_map_resource,
            cloud_shadow_pass,
            cloud_shadow_resource,
            cloud_march_pass,
            cloud_composite_pass,
            cloud_history_resource,
            cloud_output_resource,
            ssao_pass,
            ssao_blur_pass,
            ssao_raw_resource,
            ssao_resource,
            point_shadow_pass,
            point_shadow_atlas_resource,
            bloom_prefilter_pass,
            bloom_down_passes,
            bloom_up_passes,
            bloom_composite_pass,
            bloom_mip_resources,
            bloom_up_resources,
            bloom_composite_resource,
            sky_pass,
            hdr_scene_color_resource,
            scene_color_resource,
            tonemap_pass,
            fxaa_pass,
            fxaa_color_resource,
            present_blit_pass,
            path: config.path,
            config,
        })
    }

    pub fn graph(&self) -> &RenderGraph {
        &self.graph
    }

    pub fn config(&self) -> ForwardPipelineConfig {
        self.config
    }

    pub fn path(&self) -> ForwardPath {
        self.path
    }

    /// Color output path this pipeline was built for. The scene renderer must
    /// bind the forward fragment shader variant that matches it.
    pub fn color_pipeline(&self) -> ColorPipeline {
        self.config.color_pipeline
    }

    pub fn present_resource(&self) -> ResourceId {
        self.present_resource
    }

    pub fn depth_resource(&self) -> ResourceId {
        self.depth_resource
    }

    /// Graphics pass that records forward material draws.
    pub fn forward_pass(&self) -> PassId {
        self.forward_pass
    }

    /// Optional depth-only prepass pass.
    pub fn depth_prepass_pass(&self) -> Option<PassId> {
        self.depth_prepass_pass
    }

    /// Optional motion-vector prepass pass on the TAA path.
    pub fn motion_vector_pass(&self) -> Option<PassId> {
        self.motion_vector_pass
    }

    /// Transient `Rg16Float` motion-vector target written by the prepass.
    pub fn motion_vector_resource(&self) -> Option<ResourceId> {
        self.motion_vector_resource
    }

    /// Optional temporal AA pass after forward color and before bloom/tonemap.
    pub fn taa_pass(&self) -> Option<PassId> {
        self.taa_pass
    }

    /// External persistent TAA history texture sampled by the TAA pass.
    pub fn taa_history_resource(&self) -> Option<ResourceId> {
        self.taa_history_resource
    }

    /// External persistent TAA result texture consumed by bloom/tonemap; the
    /// host swaps it with the history binding each frame.
    pub fn taa_output_resource(&self) -> Option<ResourceId> {
        self.taa_output_resource
    }

    /// Whether the built topology actually contains the TAA passes.
    pub fn taa_enabled(&self) -> bool {
        self.taa_pass.is_some()
    }

    /// Effective cascade shadow-map settings after build-time normalization.
    pub fn csm_settings(&self) -> CsmSettings {
        self.config.csm
    }

    /// Optional compute pass that builds per-cluster light lists.
    pub fn cluster_build_pass(&self) -> Option<PassId> {
        self.cluster_build_pass
    }

    /// Optional compute pass that culls instances and writes indirect draws.
    pub fn visibility_cull_pass(&self) -> Option<PassId> {
        self.visibility_cull_pass
    }

    /// Optional directional CSM shadow depth pass.
    pub fn shadow_pass(&self) -> Option<PassId> {
        self.shadow_pass
    }

    /// Caller-owned external shadow atlas texture bound to `forward.shadow-map`.
    pub fn shadow_map_resource(&self) -> Option<ResourceId> {
        self.shadow_map_resource
    }

    /// Optional low-resolution cloud shadow map pass.
    pub fn cloud_shadow_pass(&self) -> Option<PassId> {
        self.cloud_shadow_pass
    }

    /// External cloud shadow map texture written by [`Self::cloud_shadow_pass`]
    /// and sampled by the forward pass.
    pub fn cloud_shadow_resource(&self) -> Option<ResourceId> {
        self.cloud_shadow_resource
    }

    /// Optional half-resolution volumetric cloud march pass.
    pub fn cloud_march_pass(&self) -> Option<PassId> {
        self.cloud_march_pass
    }

    /// Optional full-resolution volumetric cloud composite pass.
    pub fn cloud_composite_pass(&self) -> Option<PassId> {
        self.cloud_composite_pass
    }

    /// External half-resolution cloud history texture sampled by the march pass.
    pub fn cloud_history_resource(&self) -> Option<ResourceId> {
        self.cloud_history_resource
    }

    /// External half-resolution cloud result consumed by the composite pass.
    pub fn cloud_output_resource(&self) -> Option<ResourceId> {
        self.cloud_output_resource
    }

    /// Whether the built topology actually contains the volumetric cloud passes.
    pub fn volumetric_clouds_enabled(&self) -> bool {
        self.cloud_march_pass.is_some() && self.cloud_composite_pass.is_some()
    }

    /// Optional half-resolution SSAO generation pass. Runs between the depth
    /// prepass and the forward color pass.
    pub fn ssao_pass(&self) -> Option<PassId> {
        self.ssao_pass
    }

    /// Optional half-resolution depth-aware SSAO blur pass.
    pub fn ssao_blur_pass(&self) -> Option<PassId> {
        self.ssao_blur_pass
    }

    /// Transient raw AO target written by [`Self::ssao_pass`] and read by the
    /// blur pass.
    pub fn ssao_raw_resource(&self) -> Option<ResourceId> {
        self.ssao_raw_resource
    }

    /// Transient blurred AO target sampled by the forward pass.
    pub fn ssao_resource(&self) -> Option<ResourceId> {
        self.ssao_resource
    }

    /// Whether the built topology actually contains the SSAO passes. A request
    /// on the single-pass path is dropped because it cannot sample prepass
    /// depth.
    pub fn ssao_enabled(&self) -> bool {
        self.ssao_pass.is_some()
    }

    /// Optional point-light shadow atlas pass.
    pub fn point_shadow_pass(&self) -> Option<PassId> {
        self.point_shadow_pass
    }

    /// Transient point-light shadow atlas sampled by the forward pass.
    pub fn point_shadow_atlas_resource(&self) -> Option<ResourceId> {
        self.point_shadow_atlas_resource
    }

    /// Whether the built topology actually contains the point-shadow pass.
    pub fn point_shadows_enabled(&self) -> bool {
        self.point_shadow_pass.is_some()
    }

    /// Optional HDR bloom prefilter pass (scene color -> half-resolution mip0).
    pub fn bloom_prefilter_pass(&self) -> Option<PassId> {
        self.bloom_prefilter_pass
    }

    /// Two downsample passes `mip0 -> mip1` and `mip1 -> mip2`.
    pub fn bloom_down_passes(&self) -> [Option<PassId>; 2] {
        self.bloom_down_passes
    }

    /// Two tent-upsample passes `mip2 + mip1 -> up-quarter` and
    /// `up-quarter + mip0 -> up-half`.
    pub fn bloom_up_passes(&self) -> [Option<PassId>; 2] {
        self.bloom_up_passes
    }

    /// Composite pass that adds the bloom result to the HDR scene color.
    pub fn bloom_composite_pass(&self) -> Option<PassId> {
        self.bloom_composite_pass
    }

    /// Half, quarter and eighth resolution bloom mip targets.
    pub fn bloom_mip_resources(&self) -> [Option<ResourceId>; 3] {
        self.bloom_mip_resources
    }

    /// Quarter and half resolution upsample accumulators.
    pub fn bloom_up_resources(&self) -> [Option<ResourceId>; 2] {
        self.bloom_up_resources
    }

    /// Full-resolution HDR composite read by the tonemap pass.
    pub fn bloom_composite_resource(&self) -> Option<ResourceId> {
        self.bloom_composite_resource
    }

    /// Whether the built topology contains the HDR bloom chain.
    pub fn bloom_enabled(&self) -> bool {
        self.bloom_prefilter_pass.is_some()
    }

    /// Optional fullscreen procedural-sky pass that clears the scene color
    /// before the forward color pass.
    pub fn sky_pass(&self) -> Option<PassId> {
        self.sky_pass
    }

    /// Internal viewport-sized LDR scene-color target sampled by FXAA or by
    /// the present blit. In the HDR variant this is the tonemap output.
    pub fn scene_color_resource(&self) -> Option<ResourceId> {
        self.scene_color_resource
    }

    /// Optional external viewport-sized LDR target written by FXAA and sampled
    /// by the present blit; absent when FXAA writes the present target directly.
    pub fn fxaa_color_resource(&self) -> Option<ResourceId> {
        self.fxaa_color_resource
    }

    /// External half-float scene-color target written by the forward pass and
    /// sampled by the tonemap pass; present only in the HDR variant.
    pub fn hdr_scene_color_resource(&self) -> Option<ResourceId> {
        self.hdr_scene_color_resource
    }

    /// Optional fullscreen exposure/tonemap pass from HDR scene color to LDR.
    pub fn tonemap_pass(&self) -> Option<PassId> {
        self.tonemap_pass
    }

    /// Optional fullscreen LDR antialiasing pass.
    pub fn fxaa_pass(&self) -> Option<PassId> {
        self.fxaa_pass
    }

    /// Optional fullscreen upscale/present blit pass.
    pub fn present_blit_pass(&self) -> Option<PassId> {
        self.present_blit_pass
    }

    pub fn compile(
        &self,
        viewport: ViewportExtent,
        caps: &DeviceCaps,
    ) -> Result<(ExecutionPlan, ResolutionPlan), GraphError> {
        let plan = self
            .graph
            .compile_with_options(GraphCompileOptions::from_device_caps(caps))?;
        let resolution = self.graph.resolve_with_caps(viewport, caps)?;
        Ok((plan, resolution))
    }

    pub fn compile_for_device(
        &self,
        device: &Device,
        viewport: ViewportExtent,
    ) -> Result<(ExecutionPlan, ResolutionPlan), GraphError> {
        self.compile(viewport, &device.caps())
    }
}
