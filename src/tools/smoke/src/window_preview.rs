//! Real native-window preview using RenderFrameLoop, Vulkan, and the platform layer.

use std::error::Error;

use resonate_math::Vec3;

/// Number of point lights that receive a shadow atlas slot in the preview.
const PREVIEW_POINT_SHADOW_MAX_LIGHTS: u32 = 2;
/// Square face resolution of the preview point-shadow atlas.
const PREVIEW_POINT_SHADOW_FACE_RESOLUTION: u32 = 256;
/// Horizontal front-view camera position for the preview scene (Z-up world).
const PREVIEW_CAMERA_EYE: Vec3 = Vec3::new(0.0, -4.5, 0.8);
/// Horizontal front-view camera target slightly above the cube centre so the
/// horizon sits just below screen centre and the sky remains visible.
const PREVIEW_CAMERA_TARGET: Vec3 = Vec3::new(0.0, 0.0, 0.9);
/// World up vector shared by the preview and environment-capture cameras.
const PREVIEW_CAMERA_UP: Vec3 = Vec3::new(0.0, 0.0, 1.0);
/// Default preview sun elevation in degrees, matching the legacy
/// `(0.4, 0.8, 0.6)` light direction.
pub const DEFAULT_SUN_ELEVATION_DEGREES: f32 = 33.86;
/// Default preview sun azimuth in degrees, matching the legacy light direction.
pub const DEFAULT_SUN_AZIMUTH_DEGREES: f32 = 63.43;

/// Screen-space antialiasing mode requested for the preview output chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AntialiasMode {
    /// Pick from the device class, quality tier, and output path.
    Auto,
    None,
    Fxaa,
    Taa,
}

impl AntialiasMode {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "none" | "off" => Ok(Self::None),
            "fxaa" => Ok(Self::Fxaa),
            "taa" => Ok(Self::Taa),
            other => Err(format!(
                "invalid --aa mode '{other}', expected auto, off/none, fxaa or taa"
            )),
        }
    }
}

/// Requested directional cascade-shadow configuration for the preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowCascadesOption {
    /// Use the quality-tier defaults.
    Default,
    /// Disable the directional shadow pass.
    Off,
    /// Explicit cascade count (2..=4).
    Count(u32),
}

impl ShadowCascadesOption {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" | "default" => Ok(Self::Default),
            "off" | "0" => Ok(Self::Off),
            "2" | "3" | "4" => Ok(Self::Count(value.parse::<u32>().map_err(|_| {
                format!("invalid --shadow-cascades value '{value}', expected off, 2, 3 or 4")
            })?)),
            other => Err(format!(
                "invalid --shadow-cascades value '{other}', expected off, 2, 3 or 4"
            )),
        }
    }
}

/// Requested color output path for the preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorPipelineRequest {
    /// Pick from the device class and quality tier.
    Auto,
    /// Half-float HDR scene color with a separate tonemap pass.
    Hdr,
    /// LDR scene color with exposure and tone mapping applied inline.
    Ldr,
    /// LDR scene color with no tone mapping; highlights clip.
    LdrDirect,
}

impl ColorPipelineRequest {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "hdr" => Ok(Self::Hdr),
            "ldr" | "ldr-tonemapped" => Ok(Self::Ldr),
            "ldr-direct" => Ok(Self::LdrDirect),
            other => Err(format!(
                "invalid --color-pipeline value '{other}', expected hdr, ldr or ldr-direct"
            )),
        }
    }
}

/// Requested procedural-sky mode for the preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkyMode {
    /// Enable the procedural sky when its assets are available.
    Auto,
    /// Require the procedural sky; fall back to off when unsupported.
    Basic,
    /// Keep the previous clear-colour background.
    Off,
}

impl SkyMode {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "basic" => Ok(Self::Basic),
            "off" => Ok(Self::Off),
            other => Err(format!(
                "invalid --sky value '{other}', expected auto, basic or off"
            )),
        }
    }
}

/// Requested capture-based environment lighting mode for the preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IblMode {
    /// Capture the procedural sky into an environment map when supported.
    Auto,
    /// Keep the analytic environment fallback and skip the capture.
    Off,
}

impl IblMode {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "off" => Ok(Self::Off),
            other => Err(format!(
                "invalid --ibl value '{other}', expected auto or off"
            )),
        }
    }
}

/// Requested cloud mode for the preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudMode {
    /// Enable volumetric clouds on discrete GPUs with the HDR depth-prepass
    /// path when the cloud shaders are available; keep clouds off otherwise.
    Auto,
    /// Prefer volumetric clouds and fall back to the 2.5D layer when the
    /// volumetric path is unavailable.
    On,
    /// Keep the cloud-free sky and a fully lit cloud factor.
    Off,
    /// Force the legacy 2.5D cloud layer and its shadow map.
    Layered,
    /// Request volumetric clouds, logging the reason and falling back to the
    /// 2.5D layer when the path is unavailable.
    Volumetric,
}

impl CloudMode {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "on" => Ok(Self::On),
            "off" => Ok(Self::Off),
            "layered" => Ok(Self::Layered),
            "volumetric" => Ok(Self::Volumetric),
            other => Err(format!(
                "invalid --clouds value '{other}', expected auto, on, off, layered or volumetric"
            )),
        }
    }
}

/// Requested screen-space ambient occlusion mode for the preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsaoMode {
    /// Enable SSAO on discrete GPUs with the depth-prepass HDR path, keep it
    /// off on integrated/mobile/LDR tiers.
    Auto,
    /// Require SSAO; falls back with a logged reason when the selected path
    /// cannot sample prepass depth.
    On,
    /// Keep the ambient term unoccluded.
    Off,
}

impl SsaoMode {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "on" => Ok(Self::On),
            "off" => Ok(Self::Off),
            other => Err(format!(
                "invalid --ssao value '{other}', expected auto, on or off"
            )),
        }
    }
}

/// Requested HDR bloom mode for the preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BloomMode {
    /// Enable bloom on discrete GPUs with the HDR path, keep it off elsewhere.
    Auto,
    /// Require bloom; falls back with a logged reason on LDR paths.
    On,
    /// Leave the HDR scene color untouched.
    Off,
}

impl BloomMode {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "on" => Ok(Self::On),
            "off" => Ok(Self::Off),
            other => Err(format!(
                "invalid --bloom value '{other}', expected auto, on or off"
            )),
        }
    }
}

/// Requested point-light shadow mode for the preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointShadowMode {
    /// Enable point shadows on discrete GPUs with the Main/High tier.
    Auto,
    /// Require point shadows; the pipeline logs when the request is dropped.
    On,
    /// Keep point lights unshadowed.
    Off,
}

impl PointShadowMode {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "on" => Ok(Self::On),
            "off" => Ok(Self::Off),
            other => Err(format!(
                "invalid --point-shadows value '{other}', expected auto, on or off"
            )),
        }
    }
}

/// Command-line options for the real-window preview.
#[derive(Debug, Clone)]
pub struct PreviewOptions {
    pub width: u32,
    pub height: u32,
    pub frames: Option<u64>,
    pub title: String,
    pub immediate: bool,
    pub validation: bool,
    pub pipeline_cache: Option<String>,
    pub content_dir: Option<String>,
    pub render_scale: f32,
    pub exposure: f32,
    pub antialias: AntialiasMode,
    pub shadow_cascades: ShadowCascadesOption,
    pub shadow_map_size: Option<u32>,
    pub color_pipeline: ColorPipelineRequest,
    pub sky: SkyMode,
    pub ibl: IblMode,
    pub clouds: CloudMode,
    pub ssao: SsaoMode,
    pub bloom: BloomMode,
    pub point_shadows: PointShadowMode,
    pub dynamic_resolution: bool,
    pub target_fps: f32,
    pub min_render_scale: f32,
    pub sun_elevation: f32,
    pub sun_azimuth: f32,
    pub sun_cycle: Option<f32>,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            frames: None,
            title: "Resonate Preview".to_string(),
            immediate: false,
            validation: false,
            pipeline_cache: None,
            content_dir: None,
            render_scale: 1.0,
            exposure: 1.0,
            antialias: AntialiasMode::Auto,
            shadow_cascades: ShadowCascadesOption::Default,
            shadow_map_size: None,
            color_pipeline: ColorPipelineRequest::Auto,
            sky: SkyMode::Auto,
            ibl: IblMode::Auto,
            clouds: CloudMode::Auto,
            ssao: SsaoMode::Auto,
            bloom: BloomMode::Auto,
            point_shadows: PointShadowMode::Auto,
            dynamic_resolution: false,
            target_fps: 60.0,
            min_render_scale: 0.5,
            sun_elevation: DEFAULT_SUN_ELEVATION_DEGREES,
            sun_azimuth: DEFAULT_SUN_AZIMUTH_DEGREES,
            sun_cycle: None,
        }
    }
}

impl PreviewOptions {
    /// Parse preview arguments. The leading `--window` flag is accepted and ignored.
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut options = Self::default();
        let mut index = 0;
        while index < args.len() {
            match args[index].as_str() {
                "--window" => {}
                "--immediate" => options.immediate = true,
                "--width" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--width requires a value".to_string())?;
                    options.width = parse_dimension("--width", value)?;
                }
                "--height" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--height requires a value".to_string())?;
                    options.height = parse_dimension("--height", value)?;
                }
                "--frames" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--frames requires a value".to_string())?;
                    let frames = value
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --frames value '{value}'"))?;
                    if frames == 0 {
                        return Err("--frames must be greater than zero".to_string());
                    }
                    options.frames = Some(frames);
                }
                "--title" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--title requires a value".to_string())?;
                    options.title = value.clone();
                }
                "--validation" => options.validation = true,
                "--pipeline-cache" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--pipeline-cache requires a value".to_string())?;
                    if value.is_empty() {
                        return Err("--pipeline-cache path must not be empty".to_string());
                    }
                    options.pipeline_cache = Some(value.clone());
                }
                "--content-dir" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--content-dir requires a value".to_string())?;
                    if value.is_empty() {
                        return Err("--content-dir path must not be empty".to_string());
                    }
                    options.content_dir = Some(value.clone());
                }
                "--render-scale" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--render-scale requires a value".to_string())?;
                    let scale = value
                        .parse::<f32>()
                        .map_err(|_| format!("invalid --render-scale value '{value}'"))?;
                    if !scale.is_finite() || !(0.25..=1.0).contains(&scale) {
                        return Err(format!(
                            "--render-scale must be in [0.25, 1.0], got {value}"
                        ));
                    }
                    options.render_scale = scale;
                }
                "--exposure" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--exposure requires a value".to_string())?;
                    let exposure = value
                        .parse::<f32>()
                        .map_err(|_| format!("invalid --exposure value '{value}'"))?;
                    if !exposure.is_finite() || !(0.0..=16.0).contains(&exposure) {
                        return Err(format!("--exposure must be in [0.0, 16.0], got {value}"));
                    }
                    options.exposure = exposure;
                }
                "--aa" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--aa requires a value".to_string())?;
                    options.antialias = AntialiasMode::parse(value)?;
                }
                "--shadow-cascades" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--shadow-cascades requires a value".to_string())?;
                    options.shadow_cascades = ShadowCascadesOption::parse(value)?;
                }
                "--shadow-map-size" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--shadow-map-size requires a value".to_string())?;
                    let size = value
                        .parse::<u32>()
                        .map_err(|_| format!("invalid --shadow-map-size value '{value}'"))?;
                    if !matches!(size, 1024 | 2048 | 4096) {
                        return Err(format!(
                            "--shadow-map-size must be 1024, 2048 or 4096, got {value}"
                        ));
                    }
                    options.shadow_map_size = Some(size);
                }
                "--color-pipeline" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--color-pipeline requires a value".to_string())?;
                    options.color_pipeline = ColorPipelineRequest::parse(value)?;
                }
                "--sky" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--sky requires a value".to_string())?;
                    options.sky = SkyMode::parse(value)?;
                }
                "--ibl" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--ibl requires a value".to_string())?;
                    options.ibl = IblMode::parse(value)?;
                }
                "--clouds" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--clouds requires a value".to_string())?;
                    options.clouds = CloudMode::parse(value)?;
                }
                "--ssao" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--ssao requires a value".to_string())?;
                    options.ssao = SsaoMode::parse(value)?;
                }
                "--bloom" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--bloom requires a value".to_string())?;
                    options.bloom = BloomMode::parse(value)?;
                }
                "--point-shadows" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--point-shadows requires a value".to_string())?;
                    options.point_shadows = PointShadowMode::parse(value)?;
                }
                "--dynamic-resolution" => options.dynamic_resolution = true,
                "--target-fps" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--target-fps requires a value".to_string())?;
                    let target = value
                        .parse::<f32>()
                        .map_err(|_| format!("invalid --target-fps value '{value}'"))?;
                    if !target.is_finite() || !(15.0..=240.0).contains(&target) {
                        return Err(format!("--target-fps must be in [15, 240], got {value}"));
                    }
                    options.target_fps = target;
                }
                "--min-render-scale" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--min-render-scale requires a value".to_string())?;
                    let scale = value
                        .parse::<f32>()
                        .map_err(|_| format!("invalid --min-render-scale value '{value}'"))?;
                    if !scale.is_finite() || !(0.25..=1.0).contains(&scale) {
                        return Err(format!(
                            "--min-render-scale must be in [0.25, 1.0], got {value}"
                        ));
                    }
                    options.min_render_scale = scale;
                }
                "--sun-elevation" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--sun-elevation requires a value".to_string())?;
                    let elevation = value
                        .parse::<f32>()
                        .map_err(|_| format!("invalid --sun-elevation value '{value}'"))?;
                    if !elevation.is_finite() || !(-90.0..=90.0).contains(&elevation) {
                        return Err(format!("--sun-elevation must be in [-90, 90], got {value}"));
                    }
                    options.sun_elevation = elevation;
                }
                "--sun-azimuth" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--sun-azimuth requires a value".to_string())?;
                    let azimuth = value
                        .parse::<f32>()
                        .map_err(|_| format!("invalid --sun-azimuth value '{value}'"))?;
                    if !azimuth.is_finite() || !(-360.0..=360.0).contains(&azimuth) {
                        return Err(format!("--sun-azimuth must be in [-360, 360], got {value}"));
                    }
                    options.sun_azimuth = azimuth;
                }
                "--sun-cycle" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| "--sun-cycle requires a value".to_string())?;
                    let cycle = value
                        .parse::<f32>()
                        .map_err(|_| format!("invalid --sun-cycle value '{value}'"))?;
                    if !cycle.is_finite() || !(1.0..=600.0).contains(&cycle) {
                        return Err(format!("--sun-cycle must be in [1, 600], got {value}"));
                    }
                    options.sun_cycle = Some(cycle);
                }
                other => return Err(format!("unknown preview option '{other}'")),
            }
            index += 1;
        }
        // Dynamic resolution scales down from the initial render scale, so the
        // configured minimum must not exceed it.
        if options.dynamic_resolution && options.min_render_scale > options.render_scale {
            return Err(format!(
                "--min-render-scale ({}) must not exceed --render-scale ({})",
                options.min_render_scale, options.render_scale
            ));
        }
        Ok(options)
    }
}

fn parse_dimension(flag: &str, value: &str) -> Result<u32, String> {
    let parsed = value
        .parse::<u32>()
        .map_err(|_| format!("invalid {flag} value '{value}'"))?;
    if parsed == 0 || parsed > 8192 {
        return Err(format!("{flag} must be in [1, 8192], got {parsed}"));
    }
    Ok(parsed)
}

/// Run the real-window preview.
pub fn run(options: PreviewOptions) -> Result<(), Box<dyn Error>> {
    #[cfg(windows)]
    {
        renderer::run_windows(options)
    }
    #[cfg(not(windows))]
    {
        let _ = options;
        Err("window preview requires a platform entry point (Windows or Android host)".into())
    }
}

pub(crate) mod renderer {
    use std::collections::BTreeMap;
    use std::error::Error;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use super::{PREVIEW_CAMERA_EYE, PREVIEW_CAMERA_TARGET, PREVIEW_CAMERA_UP};
    use resonate_ecs::{CommandBuffer, ComponentValue, Entity, Phase, SystemExecutionInfo, World};
    use resonate_math::{Mat4, Quat, Vec3, look_at_rh_zup, perspective_rh_reverse_z};
    use resonate_platform::{PlatformBackend, PlatformEventKind};
    use resonate_render::execution::{
        FrameDataPrepareContext, FrameDataPrepareRecorder, GpuResource, RenderError, RenderQueues,
    };
    use resonate_render::extract::{
        CameraComponent, DirectionalLightComponent, MESH_INSTANCE_CAST_SHADOW,
        MESH_INSTANCE_VISIBLE, MeshInstanceComponent, PointLightComponent, RenderExtractRequest,
        RenderExtractor, RenderLight, RenderView,
    };
    use resonate_render::frame_loop::{FrameOutcome, PlatformFrameWait, RenderFrameLoop};
    use resonate_render::graph::{RenderGraph, ResourceId, ViewportExtent};
    use resonate_render::material::{
        CookedMaterial, MaterialDefinition, MaterialInstance, MaterialShaderPair, MaterialValue,
        parse_material_str,
    };
    use resonate_render::mesh::{RawMesh, parse_raw_mesh_json};
    use resonate_render::pipeline::{
        AtmosphereParameters, CloudParameters, ColorPipeline, CsmSettings,
        FORWARD_DEFAULT_SCENE_INSTANCE_CAPACITY, FORWARD_LOW_END_SCENE_INSTANCE_CAPACITY,
        ForwardPipeline, ForwardPipelineConfig, ForwardQuality, ForwardSceneRenderer,
        PointShadowSettings, SkyEnvironmentCapture, SkyEnvironmentDesc, SkyParameters,
        SkyViewDecision, SkyViewLutCache, sun_direction_from_angles, sun_elevation_degrees,
        sun_transmittance, transmittance_texture,
    };
    use resonate_render::pipeline_cache::PipelineCacheBlob;
    use resonate_render::presentation::{
        DynamicResolutionConfig, FramePacerConfig, PacingMode, Presenter,
    };
    use resonate_render::shader::{CookedShader, ShaderStageKind, SlangCompiler};
    use resonate_render::texture::{GpuTextureCache, RawTexture, parse_raw_texture_source_parts};
    use resonate_rhi::{
        AccessFlags, ColorSpace, Device, DeviceDesc, DeviceType, MemoryKind, PipelineStage,
        PresentMode, PresentResult, QueueHandle, QueueKind, SurfaceDesc, SurfaceHandle,
        SwapchainDesc, TextureDesc, TextureDimension, TextureFormat, TextureHandle, TextureLayout,
        TextureState, TextureUsage,
    };

    use super::{
        AntialiasMode, BloomMode, CloudMode, ColorPipelineRequest, IblMode,
        PREVIEW_POINT_SHADOW_FACE_RESOLUTION, PREVIEW_POINT_SHADOW_MAX_LIGHTS, PointShadowMode,
        PreviewOptions, ShadowCascadesOption, SkyMode, SsaoMode,
    };

    /// Cooked shaders used by the one-shot environment capture and prefilter.
    struct SkyEnvironmentShaders {
        vertex: CookedShader,
        capture_fragment: CookedShader,
        prefilter_vertex: CookedShader,
        prefilter_fragment: CookedShader,
    }

    /// Source metadata and pixel bytes for one preview texture.
    #[derive(Clone, Copy)]
    pub(crate) struct PreviewTextureSource<'a> {
        pub json: &'a str,
        pub pixels: &'a [u8],
    }

    /// Cooked raw textures bound by the preview material.
    pub(crate) struct PreviewTextures {
        pub albedo: RawTexture,
        pub normal: RawTexture,
        pub orm: RawTexture,
        pub emissive: RawTexture,
    }

    /// Shader/material inputs for the preview pipeline. Desktop previews
    /// compile Slang source at development time; Android previews load cooked
    /// `.rasset` artifacts produced offline on the host.
    #[allow(dead_code)]
    pub(crate) enum PreviewAssets<'a> {
        SlangSource {
            shader_source: &'a str,
            cluster_shader_source: &'a str,
            visibility_cull_shader_source: &'a str,
            shadow_shader_source: &'a str,
            motion_vector_shader_source: &'a str,
            taa_shader_source: &'a str,
            blit_shader_source: &'a str,
            tonemap_shader_source: &'a str,
            fxaa_shader_source: &'a str,
            sky_shader_source: &'a str,
            cloud_shader_source: &'a str,
            sky_prefilter_shader_source: &'a str,
            ssao_shader_source: &'a str,
            ssao_blur_shader_source: &'a str,
            bloom_shader_source: &'a str,
            bloom_up_shader_source: &'a str,
            sky_material_xml: &'a str,
            material_xml: &'a str,
            mesh_json: &'a str,
            albedo_texture: PreviewTextureSource<'a>,
            normal_texture: PreviewTextureSource<'a>,
            orm_texture: PreviewTextureSource<'a>,
            emissive_texture: PreviewTextureSource<'a>,
        },
        Cooked {
            vertex: Box<CookedShader>,
            fragment: Box<CookedShader>,
            forward_ldr_fragment: Option<Box<CookedShader>>,
            cluster_shader: Option<Box<CookedShader>>,
            visibility_cull_shader: Option<Box<CookedShader>>,
            shadow_shader: Option<Box<CookedShader>>,
            motion_vector_vertex_shader: Option<Box<CookedShader>>,
            motion_vector_fragment_shader: Option<Box<CookedShader>>,
            taa_vertex_shader: Option<Box<CookedShader>>,
            taa_fragment_shader: Option<Box<CookedShader>>,
            blit_vertex_shader: Option<Box<CookedShader>>,
            blit_fragment_shader: Option<Box<CookedShader>>,
            tonemap_vertex_shader: Option<Box<CookedShader>>,
            tonemap_fragment_shader: Option<Box<CookedShader>>,
            fxaa_vertex_shader: Option<Box<CookedShader>>,
            fxaa_fragment_shader: Option<Box<CookedShader>>,
            sky_vertex_shader: Option<Box<CookedShader>>,
            sky_fragment_shader: Option<Box<CookedShader>>,
            sky_clear_fragment_shader: Option<Box<CookedShader>>,
            sky_ldr_fragment_shader: Option<Box<CookedShader>>,
            sky_ldr_clear_fragment_shader: Option<Box<CookedShader>>,
            sky_capture_fragment_shader: Option<Box<CookedShader>>,
            sky_capture_clear_fragment_shader: Option<Box<CookedShader>>,
            cloud_shadow_fragment_shader: Option<Box<CookedShader>>,
            cloud_vertex_shader: Option<Box<CookedShader>>,
            cloud_march_fragment_shader: Option<Box<CookedShader>>,
            cloud_composite_fragment_shader: Option<Box<CookedShader>>,
            cloud_shadow_volumetric_fragment_shader: Option<Box<CookedShader>>,
            sky_prefilter_vertex_shader: Option<Box<CookedShader>>,
            sky_prefilter_fragment_shader: Option<Box<CookedShader>>,
            ssao_vertex_shader: Option<Box<CookedShader>>,
            ssao_fragment_shader: Option<Box<CookedShader>>,
            ssao_blur_vertex_shader: Option<Box<CookedShader>>,
            ssao_blur_fragment_shader: Option<Box<CookedShader>>,
            bloom_vertex_shader: Option<Box<CookedShader>>,
            bloom_up_vertex_shader: Option<Box<CookedShader>>,
            bloom_prefilter_fragment_shader: Option<Box<CookedShader>>,
            bloom_down_fragment_shader: Option<Box<CookedShader>>,
            bloom_up_fragment_shader: Option<Box<CookedShader>>,
            bloom_composite_fragment_shader: Option<Box<CookedShader>>,
            sky_material: Option<Box<CookedMaterial>>,
            material: Box<CookedMaterial>,
            mesh: RawMesh,
            textures: PreviewTextures,
        },
    }

    const PREVIEW_MESH_ASSET_ID: u64 = 1;
    const PREVIEW_MATERIAL_ASSET_ID: u64 = 1;
    // Stable asset IDs computed by the builder from the preview texture job IDs
    // (`sample.preview.texture`, `sample.preview.normal`, `sample.preview.orm`,
    // `sample.preview.emissive`).
    const PREVIEW_ALBEDO_TEXTURE_ASSET_ID: u64 = 6_380_882_201_601_836_978;
    const PREVIEW_NORMAL_TEXTURE_ASSET_ID: u64 = 17_841_971_041_345_136_520;
    const PREVIEW_ORM_TEXTURE_ASSET_ID: u64 = 12_669_041_823_268_889_949;
    const PREVIEW_EMISSIVE_TEXTURE_ASSET_ID: u64 = 12_853_477_374_806_688_490;
    const REFRESH_INTERVAL: Duration = Duration::from_micros(16_667);

    struct NoopDataRecorder;

    impl FrameDataPrepareRecorder for NoopDataRecorder {
        fn prepare(
            &mut self,
            _context: &mut FrameDataPrepareContext<'_>,
        ) -> Result<(), RenderError> {
            Ok(())
        }
    }

    /// Preview sun state derived from the command-line options.
    #[derive(Debug, Clone, Copy)]
    pub(super) struct PreviewSun {
        pub(super) elevation_degrees: f32,
        pub(super) azimuth_degrees: f32,
        pub(super) cycle_seconds: Option<f32>,
    }

    impl PreviewSun {
        pub(super) fn direction_at(&self, time_seconds: f32) -> Vec3 {
            let (elevation, azimuth) = match self.cycle_seconds {
                Some(period) if period > 0.0 => {
                    let phase = time_seconds / period * std::f32::consts::TAU;
                    let elevation =
                        (self.elevation_degrees + 15.0 * phase.sin()).clamp(-90.0, 90.0);
                    let azimuth = self.azimuth_degrees + phase.to_degrees();
                    (elevation, azimuth)
                }
                _ => (self.elevation_degrees, self.azimuth_degrees),
            };
            let [x, y, z] = sun_direction_from_angles(elevation, azimuth);
            Vec3::new(x, y, z)
                .normalize()
                .unwrap_or(Vec3::new(0.0, 0.0, 1.0))
        }
    }

    /// Runtime atmosphere state shared with the event loop for sun updates.
    struct PreviewAtmosphere {
        params: AtmosphereParameters,
        cache: SkyViewLutCache,
        sun_transmittance: [f32; 3],
        ambient: [f32; 3],
        cloud_base: Option<CloudParameters>,
    }

    struct PreviewScene {
        world: World,
        extractor: RenderExtractor,
        camera_entity: Entity,
        mesh_entity: Entity,
        light_entity: Entity,
        sun_direction: Vec3,
        mesh_bounds: (Vec3, f32),
        started: Instant,
        last_update: Option<Instant>,
        frame_number: u64,
    }

    impl PreviewScene {
        fn new(width: u32, height: u32, sun_direction: Vec3) -> Result<Self, Box<dyn Error>> {
            let mut world = World::new();
            let extractor = RenderExtractor::new(&mut world)?;
            let components = extractor.components();
            let camera = Self::camera_component(width, height)?;
            let mesh = MeshInstanceComponent::new(
                Mat4::IDENTITY,
                PREVIEW_MESH_ASSET_ID,
                PREVIEW_MATERIAL_ASSET_ID,
            )
            .with_bounds(Vec3::ZERO, 2.0);
            let light =
                DirectionalLightComponent::new(sun_direction, Vec3::new(1.0, 0.95, 0.9), 1.25);
            let point_light = PointLightComponent::new(
                Vec3::new(1.4, 1.2, 2.2),
                6.0,
                Vec3::new(0.25, 0.55, 1.0),
                4.0,
            );
            let mut buffer = CommandBuffer::new();
            buffer.spawn_placeholder([ComponentValue::new(components.camera, camera.encode())]);
            buffer
                .spawn_placeholder([ComponentValue::new(components.mesh_instance, mesh.encode())]);
            buffer.spawn_placeholder([ComponentValue::new(
                components.directional_light,
                light.encode(),
            )]);
            buffer.spawn_placeholder([ComponentValue::new(
                components.point_light,
                point_light.encode(),
            )]);
            let result = world.commit_one(&mut buffer);
            if let Some(error) = result.errors.first() {
                return Err(format!("preview scene setup failed: {}", error.message).into());
            }
            let mut spawned = result.spawned.into_iter();
            let camera_entity = spawned
                .next()
                .ok_or("preview scene did not spawn a camera entity")?;
            let mesh_entity = spawned
                .next()
                .ok_or("preview scene did not spawn a mesh entity")?;
            let light_entity = spawned
                .next()
                .ok_or("preview scene did not spawn a directional light entity")?;
            extractor.register_system(&mut world)?;
            Ok(Self {
                world,
                extractor,
                camera_entity,
                mesh_entity,
                light_entity,
                sun_direction,
                mesh_bounds: (Vec3::ZERO, 2.0),
                started: Instant::now(),
                last_update: None,
                frame_number: 0,
            })
        }

        fn elapsed_seconds(&self) -> f32 {
            self.started.elapsed().as_secs_f32()
        }

        /// Update the scene directional light when the sun moves.
        fn set_sun_direction(&mut self, sun_direction: Vec3) -> Result<(), Box<dyn Error>> {
            if sun_direction == self.sun_direction {
                return Ok(());
            }
            self.sun_direction = sun_direction;
            let components = self.extractor.components();
            let light =
                DirectionalLightComponent::new(sun_direction, Vec3::new(1.0, 0.95, 0.9), 1.25);
            let mut buffer = CommandBuffer::new();
            buffer.set_component(
                self.light_entity,
                ComponentValue::new(components.directional_light, light.encode()),
            );
            let result = self.world.commit_one(&mut buffer);
            if let Some(error) = result.errors.first() {
                return Err(format!("preview sun update failed: {}", error.message).into());
            }
            Ok(())
        }

        fn camera_component(width: u32, height: u32) -> Result<CameraComponent, Box<dyn Error>> {
            let aspect = width.max(1) as f32 / height.max(1) as f32;
            let view =
                look_at_rh_zup(PREVIEW_CAMERA_EYE, PREVIEW_CAMERA_TARGET, PREVIEW_CAMERA_UP)?;
            let projection =
                perspective_rh_reverse_z(45.0f32.to_radians(), aspect, 0.1, Some(100.0))?;
            Ok(CameraComponent::new(
                projection * view,
                PREVIEW_CAMERA_EYE,
                [0.01, 0.015, 0.03, 1.0],
            ))
        }

        fn resize(&mut self, width: u32, height: u32) -> Result<(), Box<dyn Error>> {
            let camera = Self::camera_component(width, height)?;
            let components = self.extractor.components();
            let mut buffer = CommandBuffer::new();
            buffer.set_component(
                self.camera_entity,
                ComponentValue::new(components.camera, camera.encode()),
            );
            let result = self.world.commit_one(&mut buffer);
            if let Some(error) = result.errors.first() {
                return Err(format!("preview camera update failed: {}", error.message).into());
            }
            Ok(())
        }

        fn update(&mut self, recorder: &mut ForwardSceneRenderer) -> Result<(), Box<dyn Error>> {
            let now = Instant::now();
            let time = now.duration_since(self.started).as_secs_f32();
            let delta_seconds = self
                .last_update
                .map(|previous| now.duration_since(previous).as_secs_f32())
                .unwrap_or(0.0);
            self.last_update = Some(now);
            self.frame_number = self.frame_number.saturating_add(1);
            let rotation = Quat::from_euler_xyz(Vec3::new(0.45, time * 0.9, time * 0.35));
            let model =
                Mat4::from_trs(Vec3::new(0.0, 0.0, 0.0), rotation, Vec3::new(1.0, 1.0, 1.0))?;
            let components = self.extractor.components();
            let mesh =
                MeshInstanceComponent::new(model, PREVIEW_MESH_ASSET_ID, PREVIEW_MATERIAL_ASSET_ID)
                    .with_bounds(self.mesh_bounds.0, self.mesh_bounds.1)
                    .with_flags(MESH_INSTANCE_VISIBLE | MESH_INSTANCE_CAST_SHADOW);
            let mut buffer = CommandBuffer::new();
            buffer.set_component(
                self.mesh_entity,
                ComponentValue::new(components.mesh_instance, mesh.encode()),
            );
            let result = self.world.commit_one(&mut buffer);
            if let Some(error) = result.errors.first() {
                return Err(format!("preview mesh update failed: {}", error.message).into());
            }
            self.extractor.set_request(RenderExtractRequest {
                frame_number: self.frame_number,
                time_seconds: time,
                delta_seconds,
                reset_history: false,
            });
            let run = self.world.run_phase_with_info(
                Phase::RenderExtract,
                None,
                SystemExecutionInfo {
                    frame_number: self.frame_number,
                    tick_id: 0,
                },
            )?;
            if let Some(error) = run.errors.first() {
                return Err(format!("preview render extract failed: {}", error.message).into());
            }
            recorder.set_frame_packet(self.extractor.packet());
            recorder.set_tint([
                0.08 * (time * 1.3).sin(),
                0.08 * (time * 1.7 + 1.0).sin(),
                0.08 * (time * 2.1 + 2.0).sin(),
                0.0,
            ]);
            Ok(())
        }
    }

    #[cfg(windows)]
    pub(crate) fn run_windows(options: PreviewOptions) -> Result<(), Box<dyn Error>> {
        use resonate_wrapper_windows::{ResonateWindow, WindowConfig};

        let window = ResonateWindow::create(
            WindowConfig::new(options.title.clone(), options.width, options.height)
                .with_visible(true)
                .with_resizable(true),
        )?;
        let (client_width, client_height) = window.client_size();
        if client_width == 0 || client_height == 0 {
            return Err("window client area has zero size".into());
        }
        let assets = match options.content_dir.as_deref() {
            Some(root) => load_cooked_preview_assets(std::path::Path::new(root))?,
            None => PreviewAssets::SlangSource {
                shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/forward.slang"
                )),
                cluster_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/cluster_build.slang"
                )),
                visibility_cull_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/visibility_cull.slang"
                )),
                shadow_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/shadow.slang"
                )),
                motion_vector_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/motion_vector.slang"
                )),
                taa_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/taa.slang"
                )),
                blit_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/blit.slang"
                )),
                tonemap_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/tonemap.slang"
                )),
                fxaa_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/fxaa.slang"
                )),
                sky_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/sky.slang"
                )),
                cloud_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/cloud.slang"
                )),
                sky_prefilter_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/sky_prefilter.slang"
                )),
                ssao_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/ssao.slang"
                )),
                ssao_blur_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/ssao_blur.slang"
                )),
                bloom_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/bloom.slang"
                )),
                bloom_up_shader_source: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/shaders/bloom_up.slang"
                )),
                sky_material_xml: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/materials/sky.rmat"
                )),
                material_xml: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/engine/materials/forward.rmat"
                )),
                mesh_json: include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../../assets/samples/preview/mesh.mesh.json"
                )),
                albedo_texture: PreviewTextureSource {
                    json: include_str!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../../../assets/samples/preview/checkerboard.texture.json"
                    )),
                    pixels: include_bytes!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../../../assets/samples/preview/checkerboard.rgba"
                    )),
                },
                normal_texture: PreviewTextureSource {
                    json: include_str!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../../../assets/samples/preview/normal.texture.json"
                    )),
                    pixels: include_bytes!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../../../assets/samples/preview/normal.rgba"
                    )),
                },
                orm_texture: PreviewTextureSource {
                    json: include_str!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../../../assets/samples/preview/orm.texture.json"
                    )),
                    pixels: include_bytes!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../../../assets/samples/preview/orm.rgba"
                    )),
                },
                emissive_texture: PreviewTextureSource {
                    json: include_str!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../../../assets/samples/preview/emissive.texture.json"
                    )),
                    pixels: include_bytes!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../../../assets/samples/preview/emissive.rgba"
                    )),
                },
            },
        };
        run_with_platform(
            window.backend(),
            window.native_handle(),
            client_width,
            client_height,
            options,
            assets,
        )
    }

    /// Load cooked preview assets from a content directory through AssetService.
    ///
    /// The engine catalog is mounted below the preview catalog, so sample or project
    /// content can override engine defaults that share the same asset id.
    pub(crate) fn load_cooked_preview_assets(
        content_root: &std::path::Path,
    ) -> Result<PreviewAssets<'static>, Box<dyn Error>> {
        use resonate_assets::{
            AssetFormatRegistry, AssetKindRegistry, AssetService, BlobStore, CatalogFile,
            register_raw_file_types,
        };
        use resonate_render::image::COOKED_PNG_FORMAT;
        use resonate_render::material::COOKED_MATERIAL_KIND;
        use resonate_render::mesh::COOKED_MESH_FORMAT;
        use resonate_render::shader::{COOKED_SHADER_FORMAT, ShaderStageKind};
        use resonate_render::texture::{COOKED_TEXTURE_RAW_FORMAT, RawTexture};

        const ENGINE_CATALOG_NAME: &str = "engine.rscat";
        const PREVIEW_CATALOG_NAME: &str = "preview.rscat";

        let content_dir = if content_root.join("content").is_dir() {
            content_root.join("content")
        } else {
            content_root.to_path_buf()
        };
        let engine_catalog_path = content_dir.join(ENGINE_CATALOG_NAME);
        let preview_catalog_path = content_dir.join(PREVIEW_CATALOG_NAME);
        let engine_catalog =
            CatalogFile::read_from_path(&engine_catalog_path).map_err(|error| {
                format!(
                    "failed to load engine catalog '{}': {error}",
                    engine_catalog_path.display()
                )
            })?;
        let preview_catalog =
            CatalogFile::read_from_path(&preview_catalog_path).map_err(|error| {
                format!(
                    "failed to load preview catalog '{}': {error}",
                    preview_catalog_path.display()
                )
            })?;
        let store = BlobStore::open(&content_dir)?;
        let mut kinds = AssetKindRegistry::new();
        let mut formats = AssetFormatRegistry::new();
        resonate_render::register_builtin_asset_types(&mut kinds, &mut formats)?;
        register_raw_file_types(&mut kinds, &mut formats)?;
        let mut service = AssetService::new(kinds, formats);
        service.mount(store.volume(), engine_catalog.to_catalog(), 0)?;
        service.mount(store.volume(), preview_catalog.to_catalog(), 1)?;

        let mut vertex = None;
        let mut fragment = None;
        let mut forward_ldr_fragment = None;
        let mut cluster = None;
        let mut visibility_cull = None;
        let mut shadow = None;
        let mut motion_vector_vertex = None;
        let mut motion_vector_fragment = None;
        let mut taa_vertex = None;
        let mut taa_fragment = None;
        let mut blit_vertex = None;
        let mut blit_fragment = None;
        let mut tonemap_vertex = None;
        let mut tonemap_fragment = None;
        let mut fxaa_vertex = None;
        let mut fxaa_fragment = None;
        let mut sky_vertex = None;
        let mut sky_fragment = None;
        let mut sky_clear_fragment = None;
        let mut sky_ldr_fragment = None;
        let mut sky_ldr_clear_fragment = None;
        let mut sky_capture_fragment = None;
        let mut sky_capture_clear_fragment = None;
        let mut cloud_shadow_fragment = None;
        let mut cloud_vertex = None;
        let mut cloud_march_fragment = None;
        let mut cloud_composite_fragment = None;
        let mut cloud_shadow_volumetric_fragment = None;
        let mut sky_prefilter_vertex = None;
        let mut sky_prefilter_fragment = None;
        let mut ssao_vertex = None;
        let mut ssao_fragment = None;
        let mut ssao_blur_vertex = None;
        let mut ssao_blur_fragment = None;
        let mut bloom_vertex = None;
        let mut bloom_up_vertex = None;
        let mut bloom_prefilter_fragment = None;
        let mut bloom_down_fragment = None;
        let mut bloom_up_fragment = None;
        let mut bloom_composite_fragment = None;
        let mut sky_material = None;
        let mut material = None;
        let mut mesh = None;
        let mut textures = std::collections::BTreeMap::new();
        for record in engine_catalog
            .records
            .iter()
            .chain(preview_catalog.records.iter())
        {
            let decoded = service.load_decoded(record.id)?;
            match record.format.as_str() {
                COOKED_SHADER_FORMAT => {
                    let shader = decoded.into_value::<CookedShader>()?;
                    match shader.stage {
                        ShaderStageKind::Vertex => {
                            if shader.entry_point == "vsShadow" {
                                shadow = Some(shader);
                            } else if shader.entry_point == "vsMotionVector" {
                                motion_vector_vertex = Some(shader);
                            } else if shader.entry_point == "vsTaa" {
                                taa_vertex = Some(shader);
                            } else if shader.entry_point == "vsBlit" {
                                blit_vertex = Some(shader);
                            } else if shader.entry_point == "vsTonemap" {
                                tonemap_vertex = Some(shader);
                            } else if shader.entry_point == "vsFxaa" {
                                fxaa_vertex = Some(shader);
                            } else if shader.entry_point == "vsSky" {
                                sky_vertex = Some(shader);
                            } else if shader.entry_point == "vsCloud" {
                                cloud_vertex = Some(shader);
                            } else if shader.entry_point == "vsSkyPrefilter" {
                                sky_prefilter_vertex = Some(shader);
                            } else if shader.entry_point == "vsSsao" {
                                ssao_vertex = Some(shader);
                            } else if shader.entry_point == "vsSsaoBlur" {
                                ssao_blur_vertex = Some(shader);
                            } else if shader.entry_point == "vsBloom" {
                                bloom_vertex = Some(shader);
                            } else if shader.entry_point == "vsBloomUp" {
                                bloom_up_vertex = Some(shader);
                            } else {
                                vertex = Some(shader);
                            }
                        }
                        ShaderStageKind::Fragment => {
                            if shader.entry_point == "fsMotionVector" {
                                motion_vector_fragment = Some(shader);
                            } else if shader.entry_point == "fsTaa" {
                                taa_fragment = Some(shader);
                            } else if shader.entry_point == "fsBlit" {
                                blit_fragment = Some(shader);
                            } else if shader.entry_point == "fsTonemap" {
                                tonemap_fragment = Some(shader);
                            } else if shader.entry_point == "fsFxaa" {
                                fxaa_fragment = Some(shader);
                            } else if shader.entry_point == "fsMainLdr" {
                                forward_ldr_fragment = Some(shader);
                            } else if shader.entry_point == "fsSky" {
                                sky_fragment = Some(shader);
                            } else if shader.entry_point == "fsSkyClear" {
                                sky_clear_fragment = Some(shader);
                            } else if shader.entry_point == "fsSkyLdr" {
                                sky_ldr_fragment = Some(shader);
                            } else if shader.entry_point == "fsSkyLdrClear" {
                                sky_ldr_clear_fragment = Some(shader);
                            } else if shader.entry_point == "fsSkyCapture" {
                                sky_capture_fragment = Some(shader);
                            } else if shader.entry_point == "fsSkyCaptureClear" {
                                sky_capture_clear_fragment = Some(shader);
                            } else if shader.entry_point == "fsCloudShadow" {
                                cloud_shadow_fragment = Some(shader);
                            } else if shader.entry_point == "fsCloudMarch" {
                                cloud_march_fragment = Some(shader);
                            } else if shader.entry_point == "fsCloudComposite" {
                                cloud_composite_fragment = Some(shader);
                            } else if shader.entry_point == "fsCloudShadowVolumetric" {
                                cloud_shadow_volumetric_fragment = Some(shader);
                            } else if shader.entry_point == "fsSkyPrefilter" {
                                sky_prefilter_fragment = Some(shader);
                            } else if shader.entry_point == "fsSsao" {
                                ssao_fragment = Some(shader);
                            } else if shader.entry_point == "fsSsaoBlur" {
                                ssao_blur_fragment = Some(shader);
                            } else if shader.entry_point == "fsBloomPrefilter" {
                                bloom_prefilter_fragment = Some(shader);
                            } else if shader.entry_point == "fsBloomDown" {
                                bloom_down_fragment = Some(shader);
                            } else if shader.entry_point == "fsBloomUp" {
                                bloom_up_fragment = Some(shader);
                            } else if shader.entry_point == "fsBloomComposite" {
                                bloom_composite_fragment = Some(shader);
                            } else {
                                fragment = Some(shader);
                            }
                        }
                        ShaderStageKind::Compute => {
                            if shader.entry_point == "csCullInstances" {
                                visibility_cull = Some(shader);
                            } else {
                                cluster = Some(shader);
                            }
                        }
                    }
                }
                COOKED_MATERIAL_KIND => {
                    let cooked = decoded.into_value::<CookedMaterial>()?;
                    if cooked.definition.shader.model == "sky" {
                        sky_material = Some(Box::new(cooked));
                    } else {
                        material = Some(cooked);
                    }
                }
                COOKED_MESH_FORMAT => {
                    mesh = Some(decoded.into_value::<RawMesh>()?);
                }
                COOKED_TEXTURE_RAW_FORMAT => {
                    textures.insert(record.id.0, decoded.into_value::<RawTexture>()?);
                }
                COOKED_PNG_FORMAT => {}
                _ => {}
            }
        }
        let vertex = vertex.ok_or("cooked preview assets are missing a vertex shader")?;
        let fragment = fragment.ok_or("cooked preview assets are missing a fragment shader")?;
        let material = material.ok_or("cooked preview assets are missing a material")?;
        let mesh = mesh.ok_or("cooked preview assets are missing a mesh")?;
        let textures = PreviewTextures {
            albedo: textures
                .remove(&PREVIEW_ALBEDO_TEXTURE_ASSET_ID)
                .ok_or("cooked preview assets are missing the albedo texture")?,
            normal: textures
                .remove(&PREVIEW_NORMAL_TEXTURE_ASSET_ID)
                .ok_or("cooked preview assets are missing the normal texture")?,
            orm: textures
                .remove(&PREVIEW_ORM_TEXTURE_ASSET_ID)
                .ok_or("cooked preview assets are missing the ORM texture")?,
            emissive: textures
                .remove(&PREVIEW_EMISSIVE_TEXTURE_ASSET_ID)
                .ok_or("cooked preview assets are missing the emissive texture")?,
        };
        Ok(PreviewAssets::Cooked {
            vertex: Box::new(vertex),
            fragment: Box::new(fragment),
            forward_ldr_fragment: forward_ldr_fragment.map(Box::new),
            cluster_shader: cluster.map(Box::new),
            visibility_cull_shader: visibility_cull.map(Box::new),
            shadow_shader: shadow.map(Box::new),
            motion_vector_vertex_shader: motion_vector_vertex.map(Box::new),
            motion_vector_fragment_shader: motion_vector_fragment.map(Box::new),
            taa_vertex_shader: taa_vertex.map(Box::new),
            taa_fragment_shader: taa_fragment.map(Box::new),
            blit_vertex_shader: blit_vertex.map(Box::new),
            blit_fragment_shader: blit_fragment.map(Box::new),
            tonemap_vertex_shader: tonemap_vertex.map(Box::new),
            tonemap_fragment_shader: tonemap_fragment.map(Box::new),
            fxaa_vertex_shader: fxaa_vertex.map(Box::new),
            fxaa_fragment_shader: fxaa_fragment.map(Box::new),
            sky_vertex_shader: sky_vertex.map(Box::new),
            sky_fragment_shader: sky_fragment.map(Box::new),
            sky_clear_fragment_shader: sky_clear_fragment.map(Box::new),
            sky_ldr_fragment_shader: sky_ldr_fragment.map(Box::new),
            sky_ldr_clear_fragment_shader: sky_ldr_clear_fragment.map(Box::new),
            sky_capture_fragment_shader: sky_capture_fragment.map(Box::new),
            sky_capture_clear_fragment_shader: sky_capture_clear_fragment.map(Box::new),
            cloud_shadow_fragment_shader: cloud_shadow_fragment.map(Box::new),
            cloud_vertex_shader: cloud_vertex.map(Box::new),
            cloud_march_fragment_shader: cloud_march_fragment.map(Box::new),
            cloud_composite_fragment_shader: cloud_composite_fragment.map(Box::new),
            cloud_shadow_volumetric_fragment_shader: cloud_shadow_volumetric_fragment.map(Box::new),
            sky_prefilter_vertex_shader: sky_prefilter_vertex.map(Box::new),
            sky_prefilter_fragment_shader: sky_prefilter_fragment.map(Box::new),
            ssao_vertex_shader: ssao_vertex.map(Box::new),
            ssao_fragment_shader: ssao_fragment.map(Box::new),
            ssao_blur_vertex_shader: ssao_blur_vertex.map(Box::new),
            ssao_blur_fragment_shader: ssao_blur_fragment.map(Box::new),
            bloom_vertex_shader: bloom_vertex.map(Box::new),
            bloom_up_vertex_shader: bloom_up_vertex.map(Box::new),
            bloom_prefilter_fragment_shader: bloom_prefilter_fragment.map(Box::new),
            bloom_down_fragment_shader: bloom_down_fragment.map(Box::new),
            bloom_up_fragment_shader: bloom_up_fragment.map(Box::new),
            bloom_composite_fragment_shader: bloom_composite_fragment.map(Box::new),
            sky_material,
            material: Box::new(material),
            mesh,
            textures,
        })
    }

    pub(crate) fn run_with_platform(
        platform: &dyn PlatformBackend,
        native_handle: usize,
        client_width: u32,
        client_height: u32,
        options: PreviewOptions,
        assets: PreviewAssets<'_>,
    ) -> Result<(), Box<dyn Error>> {
        println!(
            "Resonate window preview: client {}x{}, close the window to exit, resize to test swapchain rebuild",
            client_width, client_height
        );

        let instance = resonate_rhi_vulkan::create_instance_with_validation(options.validation)
            .map_err(|error| format!("failed to create Vulkan instance: {error}"))?;
        let validation_enabled = resonate_rhi_vulkan::vulkan_instance(&instance)
            .is_some_and(|vulkan| vulkan.validation_enabled());
        if options.validation {
            println!("validation: enabled={validation_enabled}");
        }
        let Some(adapter) = instance.adapters().first() else {
            return Err("Vulkan instance reported no physical devices".into());
        };
        let adapter_description = format!(
            "adapter: {} ({:?}), backend: {:?}",
            adapter.name,
            adapter.device_type,
            instance.backend()
        );
        println!("{adapter_description}");
        #[cfg(target_os = "android")]
        resonate_platform::android_log(
            resonate_platform::ANDROID_LOG_INFO,
            "ResonateSmoke",
            &format!(
                "{adapter_description}, vendor=0x{:04x}, device=0x{:04x}, features={:?}",
                adapter.vendor_id, adapter.device_id, adapter.caps.features
            ),
        );
        let device = instance.create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )?;
        let graphics_queue = device.create_queue(QueueKind::Graphics)?;

        let probe_surface =
            device.create_surface(SurfaceDesc::new(native_handle, client_width, client_height))?;
        let surfaces = device.surface_caps(probe_surface);
        let _ = device.destroy_surface(probe_surface);
        let surface_caps = surfaces?;
        let format = [
            TextureFormat::Bgra8UnormSrgb,
            TextureFormat::Rgba8UnormSrgb,
            TextureFormat::Bgra8Unorm,
            TextureFormat::Rgba8Unorm,
        ]
        .into_iter()
        .find(|candidate| surface_caps.formats.contains(candidate))
        .or_else(|| surface_caps.formats.first().copied())
        .ok_or("surface reports no supported swapchain formats")?;
        let color_space = if surface_caps
            .color_spaces
            .contains(&ColorSpace::SrgbNonLinear)
        {
            ColorSpace::SrgbNonLinear
        } else {
            surface_caps.color_spaces[0]
        };
        let present_mode =
            if options.immediate && surface_caps.present_modes.contains(&PresentMode::Immediate) {
                PresentMode::Immediate
            } else if surface_caps.present_modes.contains(&PresentMode::Fifo) {
                PresentMode::Fifo
            } else {
                surface_caps.present_modes[0]
            };
        let min_image_count = surface_caps.min_image_count.max(1);
        let desired_images = min_image_count.max(3);
        let image_count = if surface_caps.max_image_count > 0 {
            desired_images.min(surface_caps.max_image_count)
        } else {
            desired_images
        };

        let resolution_config = options
            .dynamic_resolution
            .then_some(DynamicResolutionConfig {
                min_scale: options.min_render_scale,
                max_scale: options.render_scale,
                ..DynamicResolutionConfig::default()
            });
        let presenter = Presenter::new(
            &device,
            graphics_queue,
            SurfaceDesc::new(native_handle, client_width, client_height),
            SwapchainDesc::new(SurfaceHandle::INVALID)
                .with_format(format)
                .with_color_space(color_space)
                .with_present_mode(present_mode)
                .with_image_count(image_count),
            FramePacerConfig {
                // FIFO presentation already blocks acquire/present on the
                // display refresh; stacking the pacer's independent refresh
                // timer on top can phase-lock to half refresh.
                mode: if options.immediate || present_mode == PresentMode::Fifo {
                    PacingMode::Immediate
                } else {
                    PacingMode::Vsync
                },
                refresh_interval: REFRESH_INTERVAL,
                // The pacer interval also supplies the dynamic resolution
                // target frame time, so an explicit target rate must reach it.
                target_frame_rate: options.dynamic_resolution.then_some(options.target_fps),
                max_frames_in_flight: image_count.clamp(1, 3),
            },
            resolution_config,
        )?;
        let swapchain_info = presenter.info();
        println!(
            "swapchain: {}x{}, format {:?}, color {:?}, present {:?}, images {}",
            swapchain_info.width,
            swapchain_info.height,
            swapchain_info.format,
            swapchain_info.color_space,
            swapchain_info.present_mode,
            swapchain_info.image_count
        );

        let quality = if adapter.device_type == DeviceType::DiscreteGpu {
            ForwardQuality::Main
        } else {
            ForwardQuality::Low
        };
        let depth_format = ForwardPipelineConfig::preferred_depth_format(&device.caps())
            .ok_or("device reports no supported depth format")?;
        let has_cluster_compute = match &assets {
            PreviewAssets::SlangSource {
                cluster_shader_source,
                ..
            } => !cluster_shader_source.trim().is_empty(),
            PreviewAssets::Cooked { cluster_shader, .. } => cluster_shader.is_some(),
        };
        let has_visibility_cull = match &assets {
            PreviewAssets::SlangSource {
                visibility_cull_shader_source,
                ..
            } => !visibility_cull_shader_source.trim().is_empty(),
            PreviewAssets::Cooked {
                visibility_cull_shader,
                ..
            } => visibility_cull_shader.is_some(),
        };
        let has_shadow = match &assets {
            PreviewAssets::SlangSource {
                shadow_shader_source,
                ..
            } => !shadow_shader_source.trim().is_empty(),
            PreviewAssets::Cooked { shadow_shader, .. } => shadow_shader.is_some(),
        };
        let has_motion_vector = match &assets {
            PreviewAssets::SlangSource {
                motion_vector_shader_source,
                ..
            } => !motion_vector_shader_source.trim().is_empty(),
            PreviewAssets::Cooked {
                motion_vector_vertex_shader,
                motion_vector_fragment_shader,
                ..
            } => motion_vector_vertex_shader.is_some() && motion_vector_fragment_shader.is_some(),
        };
        let has_taa = match &assets {
            PreviewAssets::SlangSource {
                taa_shader_source, ..
            } => !taa_shader_source.trim().is_empty(),
            PreviewAssets::Cooked {
                taa_vertex_shader,
                taa_fragment_shader,
                ..
            } => taa_vertex_shader.is_some() && taa_fragment_shader.is_some(),
        };
        let has_blit = match &assets {
            PreviewAssets::SlangSource {
                blit_shader_source, ..
            } => !blit_shader_source.trim().is_empty(),
            PreviewAssets::Cooked {
                blit_vertex_shader,
                blit_fragment_shader,
                ..
            } => blit_vertex_shader.is_some() && blit_fragment_shader.is_some(),
        };
        let has_tonemap = match &assets {
            PreviewAssets::SlangSource {
                tonemap_shader_source,
                ..
            } => !tonemap_shader_source.trim().is_empty(),
            PreviewAssets::Cooked {
                tonemap_vertex_shader,
                tonemap_fragment_shader,
                ..
            } => tonemap_vertex_shader.is_some() && tonemap_fragment_shader.is_some(),
        };
        let has_fxaa = match &assets {
            PreviewAssets::SlangSource {
                fxaa_shader_source, ..
            } => !fxaa_shader_source.trim().is_empty(),
            PreviewAssets::Cooked {
                fxaa_vertex_shader,
                fxaa_fragment_shader,
                ..
            } => fxaa_vertex_shader.is_some() && fxaa_fragment_shader.is_some(),
        };
        let has_forward_ldr = match &assets {
            // The inline LDR variant is another entry point in forward.slang, so
            // it is always available when source shaders are compiled.
            PreviewAssets::SlangSource { .. } => true,
            PreviewAssets::Cooked {
                forward_ldr_fragment,
                ..
            } => forward_ldr_fragment.is_some(),
        };
        let has_sky = match &assets {
            PreviewAssets::SlangSource {
                sky_shader_source,
                sky_material_xml,
                ..
            } => !sky_shader_source.trim().is_empty() && !sky_material_xml.trim().is_empty(),
            PreviewAssets::Cooked {
                sky_vertex_shader,
                sky_fragment_shader,
                sky_clear_fragment_shader,
                sky_ldr_fragment_shader,
                sky_ldr_clear_fragment_shader,
                sky_material,
                ..
            } => {
                sky_vertex_shader.is_some()
                    && (sky_fragment_shader.is_some()
                        || sky_clear_fragment_shader.is_some()
                        || sky_ldr_fragment_shader.is_some()
                        || sky_ldr_clear_fragment_shader.is_some())
                    && sky_material.is_some()
            }
        };
        let has_sky_environment = match &assets {
            PreviewAssets::SlangSource {
                sky_shader_source,
                sky_prefilter_shader_source,
                ..
            } => {
                !sky_shader_source.trim().is_empty()
                    && !sky_prefilter_shader_source.trim().is_empty()
            }
            PreviewAssets::Cooked {
                sky_vertex_shader,
                sky_capture_fragment_shader,
                sky_capture_clear_fragment_shader,
                sky_prefilter_vertex_shader,
                sky_prefilter_fragment_shader,
                ..
            } => {
                sky_vertex_shader.is_some()
                    && (sky_capture_fragment_shader.is_some()
                        || sky_capture_clear_fragment_shader.is_some())
                    && sky_prefilter_vertex_shader.is_some()
                    && sky_prefilter_fragment_shader.is_some()
            }
        };
        // The cloud shadow pass reuses the sky vertex entry point and needs its
        // own cooked fragment artifact in content-directory runs.
        let has_cloud_shadow = match &assets {
            PreviewAssets::SlangSource {
                sky_shader_source, ..
            } => !sky_shader_source.trim().is_empty(),
            PreviewAssets::Cooked {
                cloud_shadow_fragment_shader,
                ..
            } => cloud_shadow_fragment_shader.is_some(),
        };
        // Volumetric clouds need the shared fullscreen vertex shader plus the
        // march, composite and shadow fragment entry points.
        let has_cloud_volumetric = match &assets {
            PreviewAssets::SlangSource {
                cloud_shader_source,
                ..
            } => !cloud_shader_source.trim().is_empty(),
            PreviewAssets::Cooked {
                cloud_vertex_shader,
                cloud_march_fragment_shader,
                cloud_composite_fragment_shader,
                cloud_shadow_volumetric_fragment_shader,
                ..
            } => {
                cloud_vertex_shader.is_some()
                    && cloud_march_fragment_shader.is_some()
                    && cloud_composite_fragment_shader.is_some()
                    && cloud_shadow_volumetric_fragment_shader.is_some()
            }
        };
        let cloud_targets_supported = {
            let hdr = device
                .caps()
                .format_features
                .get(TextureFormat::Rgba16Float);
            let depth = device.caps().format_features.get(depth_format);
            hdr.color_attachment && hdr.sampled && hdr.linear_filter && depth.sampled
        };
        // SSAO needs its own shader pair plus a sampleable depth format and an
        // R8Unorm color attachment for the half-resolution AO targets.
        let has_ssao = match &assets {
            PreviewAssets::SlangSource {
                ssao_shader_source,
                ssao_blur_shader_source,
                ..
            } => {
                !ssao_shader_source.trim().is_empty() && !ssao_blur_shader_source.trim().is_empty()
            }
            PreviewAssets::Cooked {
                ssao_vertex_shader,
                ssao_fragment_shader,
                ssao_blur_vertex_shader,
                ssao_blur_fragment_shader,
                ..
            } => {
                ssao_vertex_shader.is_some()
                    && ssao_fragment_shader.is_some()
                    && ssao_blur_vertex_shader.is_some()
                    && ssao_blur_fragment_shader.is_some()
            }
        };
        let ssao_targets_supported = {
            let depth = device.caps().format_features.get(depth_format);
            let ao = device.caps().format_features.get(TextureFormat::R8Unorm);
            depth.sampled && ao.color_attachment && ao.sampled
        };
        let has_bloom = match &assets {
            PreviewAssets::SlangSource {
                bloom_shader_source,
                bloom_up_shader_source,
                ..
            } => {
                !bloom_shader_source.trim().is_empty() && !bloom_up_shader_source.trim().is_empty()
            }
            PreviewAssets::Cooked {
                bloom_vertex_shader,
                bloom_up_vertex_shader,
                bloom_prefilter_fragment_shader,
                bloom_down_fragment_shader,
                bloom_up_fragment_shader,
                bloom_composite_fragment_shader,
                ..
            } => {
                bloom_vertex_shader.is_some()
                    && bloom_up_vertex_shader.is_some()
                    && bloom_prefilter_fragment_shader.is_some()
                    && bloom_down_fragment_shader.is_some()
                    && bloom_up_fragment_shader.is_some()
                    && bloom_composite_fragment_shader.is_some()
            }
        };
        let bloom_targets_supported = {
            let hdr = device
                .caps()
                .format_features
                .get(TextureFormat::Rgba16Float);
            hdr.color_attachment && hdr.sampled
        };
        // The capture writes a half-float color attachment that the surface
        // shader samples with linear filtering and explicit LOD.
        let environment_format_supported = {
            let features = device
                .caps()
                .format_features
                .get(TextureFormat::Rgba16Float);
            features.color_attachment && features.sampled && features.linear_filter
        };
        let render_scale = options.render_scale;
        let dynamic_resolution = options.dynamic_resolution;
        // Dynamic resolution only rebuilds external targets and the resolution
        // plan, so the graph topology must already contain the present blit even
        // when the initial scale equals 1.0.
        let present_blit = render_scale < 1.0 || dynamic_resolution;
        if present_blit && !has_blit {
            return Err("render scale below 1.0 requires the present blit shader assets".into());
        }
        let color_pipeline = resolve_color_pipeline(
            &device,
            format,
            adapter.device_type,
            quality,
            has_tonemap,
            has_forward_ldr,
            options.color_pipeline,
        );
        let taa_targets_supported = {
            let hdr = device
                .caps()
                .format_features
                .get(TextureFormat::Rgba16Float);
            let motion = device.caps().format_features.get(TextureFormat::Rg16Float);
            hdr.color_attachment
                && hdr.sampled
                && hdr.linear_filter
                && motion.color_attachment
                && motion.sampled
        };
        let (taa, fxaa) = resolve_antialias(
            &device,
            format,
            has_fxaa,
            has_motion_vector,
            has_taa,
            taa_targets_supported,
            color_pipeline,
            matches!(quality, ForwardQuality::Main | ForwardQuality::High),
            options.antialias,
            adapter.device_type,
            quality,
        );
        let (csm, directional_shadow) =
            resolve_csm_settings(&device, quality, has_shadow, &options);
        let sky_enabled = resolve_sky(has_sky, options.sky);
        let ibl_enabled = resolve_ibl(
            sky_enabled,
            options.ibl,
            has_sky_environment,
            environment_format_supported,
        );
        let (clouds_enabled, volumetric_clouds) = resolve_clouds(
            options.clouds,
            sky_enabled,
            has_cloud_shadow,
            has_cloud_volumetric,
            color_pipeline == ColorPipeline::Hdr,
            cloud_targets_supported,
            adapter.device_type,
            quality,
        );
        let ssao_enabled = resolve_ssao(
            options.ssao,
            has_ssao,
            ssao_targets_supported,
            matches!(quality, ForwardQuality::Main | ForwardQuality::High)
                && color_pipeline != ColorPipeline::LdrDirect,
            adapter.device_type,
            quality,
        );
        let bloom_enabled = resolve_bloom(
            options.bloom,
            has_bloom,
            bloom_targets_supported,
            color_pipeline == ColorPipeline::Hdr,
            adapter.device_type,
            quality,
        );
        let point_shadow_targets_supported = {
            let depth = device.caps().format_features.get(depth_format);
            depth.depth_stencil_attachment && depth.sampled
        };
        let point_shadows_enabled = resolve_point_shadows(
            options.point_shadows,
            has_shadow,
            point_shadow_targets_supported,
            adapter.device_type,
            quality,
        );
        let forward = ForwardPipeline::build(
            ForwardPipelineConfig::for_quality(format, depth_format, quality)
                .with_cluster_build_compute(has_cluster_compute)
                .with_visibility_cull(has_visibility_cull)
                .with_directional_shadow(directional_shadow)
                .with_present_blit(present_blit)
                .with_color_pipeline(color_pipeline)
                .with_fxaa(fxaa)
                .with_taa(taa)
                .with_csm_settings(csm)
                .with_sky(sky_enabled)
                .with_clouds(clouds_enabled)
                .with_volumetric_clouds(volumetric_clouds)
                .with_ssao(ssao_enabled)
                .with_bloom(bloom_enabled)
                .with_point_shadows(
                    point_shadows_enabled,
                    PREVIEW_POINT_SHADOW_MAX_LIGHTS,
                    PREVIEW_POINT_SHADOW_FACE_RESOLUTION,
                ),
        )?;
        log_startup(&format!(
            "forward pipeline: {:?} (depth {:?}, {} passes, cluster compute {}, visibility cull {}, directional shadow {}, present blit {}, color pipeline {:?}, taa {}, fxaa {}, sky {}, clouds {} ({}), ssao {}, bloom {}, render scale {:.2}, exposure {:.2})",
            forward.path(),
            depth_format,
            forward.graph().pass_count(),
            if has_cluster_compute { "on" } else { "off" },
            if has_visibility_cull { "on" } else { "off" },
            if directional_shadow { "on" } else { "off" },
            if present_blit { "on" } else { "off" },
            color_pipeline,
            if taa { "on" } else { "off" },
            if fxaa { "on" } else { "off" },
            if sky_enabled { "on" } else { "off" },
            if clouds_enabled { "on" } else { "off" },
            if volumetric_clouds {
                "volumetric"
            } else {
                "layered"
            },
            if ssao_enabled { "on" } else { "off" },
            if bloom_enabled { "on" } else { "off" },
            render_scale,
            options.exposure
        ));
        if dynamic_resolution {
            println!(
                "dynamic resolution: on (target {:.1} fps, scale [{:.2}, {:.2}])",
                options.target_fps, options.min_render_scale, render_scale
            );
        } else {
            println!("dynamic resolution: off (static render scale {render_scale:.2})");
        }
        let graph = forward.graph();
        let render_extent =
            scaled_viewport(swapchain_info.width, swapchain_info.height, render_scale);
        let (plan, resolution) = forward.compile(render_extent, &device.caps())?;

        let pipeline_cache_path = options.pipeline_cache.as_ref().map(PathBuf::from);
        let mut initial_cache_data = Vec::new();
        if let Some(path) = &pipeline_cache_path {
            match PipelineCacheBlob::load(path) {
                Ok(Some(blob)) if blob.matches_device(&device) => {
                    println!(
                        "loaded pipeline cache: {} bytes from {}",
                        blob.data.len(),
                        path.display()
                    );
                    initial_cache_data = blob.data;
                }
                Ok(Some(blob)) => eprintln!(
                    "ignoring pipeline cache {} for incompatible device/driver (backend {:?}, vendor=0x{:04X}, device=0x{:04X}, driver=0x{:08X})",
                    path.display(),
                    blob.backend,
                    blob.vendor_id,
                    blob.device_id,
                    blob.driver_version
                ),
                Ok(None) => println!(
                    "pipeline cache {} not found; starting with an empty cache",
                    path.display()
                ),
                Err(error) => {
                    eprintln!("failed to load pipeline cache {}: {error}", path.display())
                }
            }
        }
        let (
            vertex_shader,
            fragment_shader,
            forward_ldr_fragment,
            material,
            mesh,
            textures,
            cluster_shader,
            visibility_cull_shader,
            shadow_shader,
            motion_vector_shaders,
            taa_shaders,
            blit_shaders,
            tonemap_shaders,
            fxaa_shaders,
            sky_shaders,
            sky_environment_shaders,
            cloud_shadow_shaders,
            cloud_shaders,
            ssao_shaders,
            bloom_shaders,
            sky_parameters,
        ) = match assets {
            PreviewAssets::SlangSource {
                shader_source,
                cluster_shader_source,
                visibility_cull_shader_source,
                shadow_shader_source,
                motion_vector_shader_source,
                taa_shader_source,
                blit_shader_source,
                tonemap_shader_source,
                fxaa_shader_source,
                sky_shader_source,
                cloud_shader_source,
                sky_prefilter_shader_source,
                ssao_shader_source,
                ssao_blur_shader_source,
                bloom_shader_source,
                bloom_up_shader_source,
                sky_material_xml,
                material_xml,
                mesh_json,
                albedo_texture,
                normal_texture,
                orm_texture,
                emissive_texture,
            } => {
                let slangc = SlangCompiler::discover()
                    .map_err(|error| format!("Slang preview pipeline requires slangc: {error}"))?;
                let vertex_shader = slangc.compile_vulkan_spirv_source(
                    shader_source,
                    "forward",
                    "vsMain",
                    ShaderStageKind::Vertex,
                )?;
                let fragment_shader = slangc.compile_vulkan_spirv_source(
                    shader_source,
                    "forward",
                    "fsMain",
                    ShaderStageKind::Fragment,
                )?;
                // Only compile the inline LDR variant when the selected color
                // pipeline needs it; Slang compilation is the slowest preview
                // startup cost.
                let forward_ldr_fragment = if color_pipeline == ColorPipeline::LdrTonemapped {
                    Some(slangc.compile_vulkan_spirv_source(
                        shader_source,
                        "forward_ldr",
                        "fsMainLdr",
                        ShaderStageKind::Fragment,
                    )?)
                } else {
                    None
                };
                let cluster_shader = if cluster_shader_source.trim().is_empty() {
                    None
                } else {
                    Some(slangc.compile_vulkan_spirv_source(
                        cluster_shader_source,
                        "cluster_build",
                        "csBuildClusters",
                        ShaderStageKind::Compute,
                    )?)
                };
                let visibility_cull_shader = if visibility_cull_shader_source.trim().is_empty() {
                    None
                } else {
                    Some(slangc.compile_vulkan_spirv_source(
                        visibility_cull_shader_source,
                        "visibility_cull",
                        "csCullInstances",
                        ShaderStageKind::Compute,
                    )?)
                };
                let shadow_shader = if shadow_shader_source.trim().is_empty() {
                    None
                } else {
                    Some(slangc.compile_vulkan_spirv_source(
                        shadow_shader_source,
                        "shadow",
                        "vsShadow",
                        ShaderStageKind::Vertex,
                    )?)
                };
                let motion_vector_shaders = if taa && !motion_vector_shader_source.trim().is_empty()
                {
                    let vertex = slangc.compile_vulkan_spirv_source(
                        motion_vector_shader_source,
                        "motion_vector",
                        "vsMotionVector",
                        ShaderStageKind::Vertex,
                    )?;
                    let fragment = slangc.compile_vulkan_spirv_source(
                        motion_vector_shader_source,
                        "motion_vector",
                        "fsMotionVector",
                        ShaderStageKind::Fragment,
                    )?;
                    Some((vertex, fragment))
                } else {
                    None
                };
                let taa_shaders = if taa && !taa_shader_source.trim().is_empty() {
                    let vertex = slangc.compile_vulkan_spirv_source(
                        taa_shader_source,
                        "taa",
                        "vsTaa",
                        ShaderStageKind::Vertex,
                    )?;
                    let fragment = slangc.compile_vulkan_spirv_source(
                        taa_shader_source,
                        "taa",
                        "fsTaa",
                        ShaderStageKind::Fragment,
                    )?;
                    Some((vertex, fragment))
                } else {
                    None
                };
                let blit_shaders = if blit_shader_source.trim().is_empty() {
                    None
                } else {
                    let vs = slangc.compile_vulkan_spirv_source(
                        blit_shader_source,
                        "blit",
                        "vsBlit",
                        ShaderStageKind::Vertex,
                    )?;
                    let fs = slangc.compile_vulkan_spirv_source(
                        blit_shader_source,
                        "blit",
                        "fsBlit",
                        ShaderStageKind::Fragment,
                    )?;
                    Some((vs, fs))
                };
                let tonemap_shaders = if tonemap_shader_source.trim().is_empty() {
                    None
                } else {
                    let vs = slangc.compile_vulkan_spirv_source(
                        tonemap_shader_source,
                        "tonemap",
                        "vsTonemap",
                        ShaderStageKind::Vertex,
                    )?;
                    let fs = slangc.compile_vulkan_spirv_source(
                        tonemap_shader_source,
                        "tonemap",
                        "fsTonemap",
                        ShaderStageKind::Fragment,
                    )?;
                    Some((vs, fs))
                };
                let material_definition = parse_material_str("preview.rmat", material_xml)?;
                let mesh = parse_raw_mesh_json(mesh_json)?;
                let textures = PreviewTextures {
                    albedo: parse_raw_texture_source_parts(
                        albedo_texture.json,
                        albedo_texture.pixels,
                    )?,
                    normal: parse_raw_texture_source_parts(
                        normal_texture.json,
                        normal_texture.pixels,
                    )?,
                    orm: parse_raw_texture_source_parts(orm_texture.json, orm_texture.pixels)?,
                    emissive: parse_raw_texture_source_parts(
                        emissive_texture.json,
                        emissive_texture.pixels,
                    )?,
                };
                let fxaa_shaders = if fxaa_shader_source.trim().is_empty() {
                    None
                } else {
                    let vs = slangc.compile_vulkan_spirv_source(
                        fxaa_shader_source,
                        "fxaa",
                        "vsFxaa",
                        ShaderStageKind::Vertex,
                    )?;
                    let fs = slangc.compile_vulkan_spirv_source(
                        fxaa_shader_source,
                        "fxaa",
                        "fsFxaa",
                        ShaderStageKind::Fragment,
                    )?;
                    Some((vs, fs))
                };
                let sky_clouds = clouds_enabled && !volumetric_clouds;
                let sky_parameters = if sky_enabled {
                    let definition = parse_material_str("sky.rmat", sky_material_xml)?;
                    let mut parameters = sky_parameters_from_material(&definition)?;
                    parameters.cloud_enabled &= sky_clouds;
                    Some(parameters)
                } else {
                    None
                };
                let sky_shaders = if !sky_enabled {
                    None
                } else {
                    let vs = slangc.compile_vulkan_spirv_source(
                        sky_shader_source,
                        "sky",
                        "vsSky",
                        ShaderStageKind::Vertex,
                    )?;
                    // The sky mirrors the forward variant: the inline LDR path
                    // uses the tone-mapped entry point, every other path keeps
                    // linear HDR radiance. Cloud-free entry points compile the
                    // base radiance without the cloud branch, so a disabled
                    // cloud layer stays off the low-end shader path entirely.
                    let (module, entry) = match (color_pipeline, sky_clouds) {
                        (ColorPipeline::LdrTonemapped, true) => ("sky_ldr", "fsSkyLdr"),
                        (ColorPipeline::LdrTonemapped, false) => ("sky_ldr_clear", "fsSkyLdrClear"),
                        (_, true) => ("sky", "fsSky"),
                        (_, false) => ("sky_clear", "fsSkyClear"),
                    };
                    let fs = slangc.compile_vulkan_spirv_source(
                        sky_shader_source,
                        module,
                        entry,
                        ShaderStageKind::Fragment,
                    )?;
                    Some((vs, fs))
                };
                // The environment capture reuses the sky vertex entry point, so
                // it never compiles a second copy of the fullscreen triangle.
                let sky_environment_shaders = if !ibl_enabled {
                    None
                } else {
                    let vertex = sky_shaders
                        .as_ref()
                        .map(|(vertex, _)| vertex.clone())
                        .ok_or("environment capture requires the procedural sky shaders")?;
                    let (module, entry) = if sky_clouds {
                        ("sky_capture", "fsSkyCapture")
                    } else {
                        ("sky_capture_clear", "fsSkyCaptureClear")
                    };
                    let capture_fragment = slangc.compile_vulkan_spirv_source(
                        sky_shader_source,
                        module,
                        entry,
                        ShaderStageKind::Fragment,
                    )?;
                    let prefilter_vertex = slangc.compile_vulkan_spirv_source(
                        sky_prefilter_shader_source,
                        "sky_prefilter",
                        "vsSkyPrefilter",
                        ShaderStageKind::Vertex,
                    )?;
                    let prefilter_fragment = slangc.compile_vulkan_spirv_source(
                        sky_prefilter_shader_source,
                        "sky_prefilter",
                        "fsSkyPrefilter",
                        ShaderStageKind::Fragment,
                    )?;
                    Some(SkyEnvironmentShaders {
                        vertex,
                        capture_fragment,
                        prefilter_vertex,
                        prefilter_fragment,
                    })
                };
                // The 2.5D cloud shadow map reuses the sky vertex entry point;
                // only the transmittance fragment shader is extra.
                let cloud_shadow_shaders = if !sky_clouds {
                    None
                } else {
                    let vertex = sky_shaders
                        .as_ref()
                        .map(|(vertex, _)| vertex.clone())
                        .ok_or("cloud shadows require the procedural sky shaders")?;
                    let fragment = slangc.compile_vulkan_spirv_source(
                        sky_shader_source,
                        "sky_cloud_shadow",
                        "fsCloudShadow",
                        ShaderStageKind::Fragment,
                    )?;
                    Some((vertex, fragment))
                };
                let cloud_shaders = if !volumetric_clouds || cloud_shader_source.trim().is_empty() {
                    None
                } else {
                    let vertex = slangc.compile_vulkan_spirv_source(
                        cloud_shader_source,
                        "cloud",
                        "vsCloud",
                        ShaderStageKind::Vertex,
                    )?;
                    let march = slangc.compile_vulkan_spirv_source(
                        cloud_shader_source,
                        "cloud",
                        "fsCloudMarch",
                        ShaderStageKind::Fragment,
                    )?;
                    let composite = slangc.compile_vulkan_spirv_source(
                        cloud_shader_source,
                        "cloud",
                        "fsCloudComposite",
                        ShaderStageKind::Fragment,
                    )?;
                    let shadow = slangc.compile_vulkan_spirv_source(
                        cloud_shader_source,
                        "cloud_shadow_volumetric",
                        "fsCloudShadowVolumetric",
                        ShaderStageKind::Fragment,
                    )?;
                    Some((vertex, march, composite, shadow))
                };
                let ssao_shaders = if !ssao_enabled
                    || ssao_shader_source.trim().is_empty()
                    || ssao_blur_shader_source.trim().is_empty()
                {
                    None
                } else {
                    let vertex = slangc.compile_vulkan_spirv_source(
                        ssao_shader_source,
                        "ssao",
                        "vsSsao",
                        ShaderStageKind::Vertex,
                    )?;
                    let fragment = slangc.compile_vulkan_spirv_source(
                        ssao_shader_source,
                        "ssao",
                        "fsSsao",
                        ShaderStageKind::Fragment,
                    )?;
                    let blur_vertex = slangc.compile_vulkan_spirv_source(
                        ssao_blur_shader_source,
                        "ssao_blur",
                        "vsSsaoBlur",
                        ShaderStageKind::Vertex,
                    )?;
                    let blur = slangc.compile_vulkan_spirv_source(
                        ssao_blur_shader_source,
                        "ssao_blur",
                        "fsSsaoBlur",
                        ShaderStageKind::Fragment,
                    )?;
                    Some((vertex, fragment, blur_vertex, blur))
                };
                let bloom_shaders = if !bloom_enabled
                    || bloom_shader_source.trim().is_empty()
                    || bloom_up_shader_source.trim().is_empty()
                {
                    None
                } else {
                    let vertex = slangc.compile_vulkan_spirv_source(
                        bloom_shader_source,
                        "bloom",
                        "vsBloom",
                        ShaderStageKind::Vertex,
                    )?;
                    let prefilter = slangc.compile_vulkan_spirv_source(
                        bloom_shader_source,
                        "bloom_prefilter",
                        "fsBloomPrefilter",
                        ShaderStageKind::Fragment,
                    )?;
                    let down = slangc.compile_vulkan_spirv_source(
                        bloom_shader_source,
                        "bloom_down",
                        "fsBloomDown",
                        ShaderStageKind::Fragment,
                    )?;
                    let up_vertex = slangc.compile_vulkan_spirv_source(
                        bloom_up_shader_source,
                        "bloom_up",
                        "vsBloomUp",
                        ShaderStageKind::Vertex,
                    )?;
                    let up = slangc.compile_vulkan_spirv_source(
                        bloom_up_shader_source,
                        "bloom_up",
                        "fsBloomUp",
                        ShaderStageKind::Fragment,
                    )?;
                    let composite = slangc.compile_vulkan_spirv_source(
                        bloom_up_shader_source,
                        "bloom_composite",
                        "fsBloomComposite",
                        ShaderStageKind::Fragment,
                    )?;
                    Some((vertex, up_vertex, prefilter, down, up, composite))
                };
                (
                    vertex_shader,
                    fragment_shader,
                    forward_ldr_fragment,
                    MaterialInstance::new(material_definition)?,
                    mesh,
                    textures,
                    cluster_shader,
                    visibility_cull_shader,
                    shadow_shader,
                    motion_vector_shaders,
                    taa_shaders,
                    blit_shaders,
                    tonemap_shaders,
                    fxaa_shaders,
                    sky_shaders,
                    sky_environment_shaders,
                    cloud_shadow_shaders,
                    cloud_shaders,
                    ssao_shaders,
                    bloom_shaders,
                    sky_parameters,
                )
            }
            PreviewAssets::Cooked {
                vertex,
                fragment,
                forward_ldr_fragment,
                cluster_shader,
                visibility_cull_shader,
                shadow_shader,
                motion_vector_vertex_shader,
                motion_vector_fragment_shader,
                taa_vertex_shader,
                taa_fragment_shader,
                blit_vertex_shader,
                blit_fragment_shader,
                tonemap_vertex_shader,
                tonemap_fragment_shader,
                fxaa_vertex_shader,
                fxaa_fragment_shader,
                sky_vertex_shader,
                sky_fragment_shader,
                sky_clear_fragment_shader,
                sky_ldr_fragment_shader,
                sky_ldr_clear_fragment_shader,
                sky_capture_fragment_shader,
                sky_capture_clear_fragment_shader,
                cloud_shadow_fragment_shader,
                cloud_vertex_shader,
                cloud_march_fragment_shader,
                cloud_composite_fragment_shader,
                cloud_shadow_volumetric_fragment_shader,
                sky_prefilter_vertex_shader,
                sky_prefilter_fragment_shader,
                ssao_vertex_shader,
                ssao_fragment_shader,
                ssao_blur_vertex_shader,
                ssao_blur_fragment_shader,
                bloom_vertex_shader,
                bloom_up_vertex_shader,
                bloom_prefilter_fragment_shader,
                bloom_down_fragment_shader,
                bloom_up_fragment_shader,
                bloom_composite_fragment_shader,
                sky_material,
                material,
                mesh,
                textures,
            } => {
                // The LDR variant reuses the HDR vertex artifact: both entry
                // points reflect the same vertex contract and frame-view block.
                let forward_ldr_fragment = forward_ldr_fragment.map(|shader| *shader);
                let material = MaterialInstance::from_cooked(&material)?;
                let motion_vector_shaders =
                    match (motion_vector_vertex_shader, motion_vector_fragment_shader) {
                        (Some(vertex), Some(fragment)) => Some((*vertex, *fragment)),
                        _ => None,
                    };
                let taa_shaders = match (taa_vertex_shader, taa_fragment_shader) {
                    (Some(vertex), Some(fragment)) => Some((*vertex, *fragment)),
                    _ => None,
                };
                let blit_shaders = match (blit_vertex_shader, blit_fragment_shader) {
                    (Some(vertex), Some(fragment)) => Some((*vertex, *fragment)),
                    _ => None,
                };
                let tonemap_shaders = match (tonemap_vertex_shader, tonemap_fragment_shader) {
                    (Some(vertex), Some(fragment)) => Some((*vertex, *fragment)),
                    _ => None,
                };
                let fxaa_shaders = match (fxaa_vertex_shader, fxaa_fragment_shader) {
                    (Some(vertex), Some(fragment)) => Some((*vertex, *fragment)),
                    _ => None,
                };
                let sky_clouds = clouds_enabled && !volumetric_clouds;
                let sky_parameters = match (sky_enabled, sky_material.as_deref()) {
                    (true, Some(material)) => {
                        let mut parameters = sky_parameters_from_material(&material.definition)?;
                        parameters.cloud_enabled &= sky_clouds;
                        Some(parameters)
                    }
                    _ => None,
                };
                // Prefer the cloud-free cooked variant whenever clouds are off.
                // A pre-cloud content set only has the cloud-capable shaders,
                // so fall back to those when the clear variant is absent.
                let sky_fragment =
                    match (color_pipeline == ColorPipeline::LdrTonemapped, sky_clouds) {
                        (true, false) => sky_ldr_clear_fragment_shader.or(sky_ldr_fragment_shader),
                        (true, true) => sky_ldr_fragment_shader.or(sky_ldr_clear_fragment_shader),
                        (false, false) => sky_clear_fragment_shader.or(sky_fragment_shader),
                        (false, true) => sky_fragment_shader.or(sky_clear_fragment_shader),
                    };
                let sky_shaders = match (sky_vertex_shader, sky_fragment) {
                    (Some(vertex), Some(fragment)) if sky_material.is_some() => {
                        Some((*vertex, *fragment))
                    }
                    _ => None,
                };
                let sky_environment_shaders = if !ibl_enabled {
                    None
                } else {
                    match (
                        sky_shaders.as_ref().map(|(vertex, _)| vertex.clone()),
                        if sky_clouds {
                            sky_capture_fragment_shader.or(sky_capture_clear_fragment_shader)
                        } else {
                            sky_capture_clear_fragment_shader.or(sky_capture_fragment_shader)
                        },
                        sky_prefilter_vertex_shader,
                        sky_prefilter_fragment_shader,
                    ) {
                        (Some(vertex), Some(capture), Some(prefilter_vs), Some(prefilter_fs)) => {
                            Some(SkyEnvironmentShaders {
                                vertex,
                                capture_fragment: *capture,
                                prefilter_vertex: *prefilter_vs,
                                prefilter_fragment: *prefilter_fs,
                            })
                        }
                        _ => None,
                    }
                };
                let cloud_shadow_shaders = if !sky_clouds {
                    None
                } else {
                    match (
                        sky_shaders.as_ref().map(|(vertex, _)| vertex.clone()),
                        cloud_shadow_fragment_shader,
                    ) {
                        (Some(vertex), Some(fragment)) => Some((vertex, *fragment)),
                        _ => None,
                    }
                };
                let cloud_shaders = if !volumetric_clouds {
                    None
                } else {
                    match (
                        cloud_vertex_shader,
                        cloud_march_fragment_shader,
                        cloud_composite_fragment_shader,
                        cloud_shadow_volumetric_fragment_shader,
                    ) {
                        (Some(vertex), Some(march), Some(composite), Some(shadow)) => {
                            Some((*vertex, *march, *composite, *shadow))
                        }
                        _ => None,
                    }
                };
                let ssao_shaders = if !ssao_enabled {
                    None
                } else {
                    match (
                        ssao_vertex_shader,
                        ssao_fragment_shader,
                        ssao_blur_vertex_shader,
                        ssao_blur_fragment_shader,
                    ) {
                        (Some(vertex), Some(fragment), Some(blur_vertex), Some(blur)) => {
                            Some((*vertex, *fragment, *blur_vertex, *blur))
                        }
                        _ => None,
                    }
                };
                let bloom_shaders = if !bloom_enabled {
                    None
                } else {
                    match (
                        bloom_vertex_shader,
                        bloom_up_vertex_shader,
                        bloom_prefilter_fragment_shader,
                        bloom_down_fragment_shader,
                        bloom_up_fragment_shader,
                        bloom_composite_fragment_shader,
                    ) {
                        (
                            Some(vertex),
                            Some(up_vertex),
                            Some(prefilter),
                            Some(down),
                            Some(up),
                            Some(composite),
                        ) => Some((*vertex, *up_vertex, *prefilter, *down, *up, *composite)),
                        _ => None,
                    }
                };
                (
                    *vertex,
                    *fragment,
                    forward_ldr_fragment,
                    material,
                    mesh,
                    textures,
                    cluster_shader.map(|shader| *shader),
                    visibility_cull_shader.map(|shader| *shader),
                    shadow_shader.map(|shader| *shader),
                    motion_vector_shaders,
                    taa_shaders,
                    blit_shaders,
                    tonemap_shaders,
                    fxaa_shaders,
                    sky_shaders,
                    sky_environment_shaders,
                    cloud_shadow_shaders,
                    cloud_shaders,
                    ssao_shaders,
                    bloom_shaders,
                    sky_parameters,
                )
            }
        };
        let shaders = match (color_pipeline, forward_ldr_fragment) {
            (ColorPipeline::LdrTonemapped, Some(fragment)) => {
                MaterialShaderPair::new(vertex_shader, fragment)?
            }
            (ColorPipeline::LdrTonemapped, None) => {
                return Err(
                    "the ldr color pipeline requires the cooked inline LDR fragment shader".into(),
                );
            }
            _ => MaterialShaderPair::new(vertex_shader, fragment_shader)?,
        };
        let mut texture_cache = GpuTextureCache::new();
        texture_cache.upload(
            &device,
            graphics_queue,
            PREVIEW_ALBEDO_TEXTURE_ASSET_ID,
            &textures.albedo,
        )?;
        texture_cache.upload(
            &device,
            graphics_queue,
            PREVIEW_NORMAL_TEXTURE_ASSET_ID,
            &textures.normal,
        )?;
        texture_cache.upload(
            &device,
            graphics_queue,
            PREVIEW_ORM_TEXTURE_ASSET_ID,
            &textures.orm,
        )?;
        texture_cache.upload(
            &device,
            graphics_queue,
            PREVIEW_EMISSIVE_TEXTURE_ASSET_ID,
            &textures.emissive,
        )?;
        let mut recorder = ForwardSceneRenderer::new(
            &device,
            graphics_queue,
            shaders,
            material,
            texture_cache,
            initial_cache_data,
            forward.forward_pass(),
        )?;
        recorder.set_depth_prepass_pass(forward.depth_prepass_pass());
        let has_compute_shader = cluster_shader.is_some() || visibility_cull_shader.is_some();
        if let Some(cluster_shader) = cluster_shader {
            recorder.set_cluster_compute_shader(&device, cluster_shader)?;
            recorder.set_cluster_build_pass(forward.cluster_build_pass());
        }
        if let Some(visibility_cull_shader) = visibility_cull_shader {
            recorder.set_visibility_cull_shader(&device, visibility_cull_shader)?;
            recorder.set_visibility_cull_pass(forward.visibility_cull_pass());
        }
        if let Some(shadow_shader) = shadow_shader {
            recorder.set_shadow_shader(&device, shadow_shader)?;
            recorder.set_shadow_pass(forward.shadow_pass());
        }
        // Reconfigure the slot ring and shadow atlas before any frame is
        // recorded so the renderer matches the graph's fixed atlas extent.
        recorder.set_csm_settings(&device, csm)?;
        let scene_capacity = if adapter.device_type == DeviceType::DiscreteGpu {
            FORWARD_DEFAULT_SCENE_INSTANCE_CAPACITY
        } else {
            FORWARD_LOW_END_SCENE_INSTANCE_CAPACITY
        };
        recorder.set_scene_instance_capacity(&device, scene_capacity)?;
        log_startup(&format!(
            "capacity: scene_instances capacity={scene_capacity} ({:?} {quality:?})",
            adapter.device_type
        ));
        if let Some((blit_vertex, blit_fragment)) = blit_shaders {
            recorder.set_present_blit_shader(&device, blit_vertex, blit_fragment)?;
            recorder.set_present_blit_pass(forward.present_blit_pass());
        }
        if forward.tonemap_pass().is_some()
            && let Some((tonemap_vertex, tonemap_fragment)) = tonemap_shaders
        {
            recorder.set_tonemap_shader(&device, tonemap_vertex, tonemap_fragment)?;
            recorder.set_tonemap_pass(forward.tonemap_pass());
            recorder.set_tonemap_exposure(options.exposure);
        }
        // The inline LDR variant reads exposure from the frame-view block, so the
        // value must be uploaded even when no tonemap pass exists.
        recorder.set_scene_exposure(options.exposure);
        let preview_sun = PreviewSun {
            elevation_degrees: options.sun_elevation,
            azimuth_degrees: options.sun_azimuth,
            cycle_seconds: options.sun_cycle,
        };
        let initial_sun_direction = preview_sun.direction_at(0.0);
        let mut preview_atmosphere: Option<PreviewAtmosphere> = None;
        let mut sky_parameters = sky_parameters;
        let mut atmosphere_sky_view: Option<RawTexture> = None;
        let mut atmosphere_sun_transmittance = [1.0f32; 3];
        let mut atmosphere_ambient = [0.16f32, 0.18, 0.22];
        if sky_enabled {
            let atmosphere_started = std::time::Instant::now();
            let atmosphere = AtmosphereParameters::default();
            let sun_array = [
                initial_sun_direction.x,
                initial_sun_direction.y,
                initial_sun_direction.z,
            ];
            let transmittance = transmittance_texture();
            let mut cache = SkyViewLutCache::default();
            let index = match cache.request(&atmosphere, sun_array, std::time::Instant::now()) {
                SkyViewDecision::Baked(index)
                | SkyViewDecision::Hit(index)
                | SkyViewDecision::Throttled(index) => index,
            };
            let entry = cache
                .entry(index)
                .ok_or("atmosphere sky-view cache is empty")?;
            let sky_view = entry.texture.clone();
            let irradiance = entry.irradiance;
            match recorder.set_atmosphere_luts(&device, graphics_queue, transmittance, &sky_view) {
                Ok(()) => {
                    if let Some(parameters) = sky_parameters.as_mut() {
                        parameters.atmosphere_enabled = true;
                        parameters.atmosphere_height = atmosphere.atmosphere_height;
                    }
                    atmosphere_sun_transmittance = sun_transmittance(&atmosphere, 0.0, sun_array);
                    atmosphere_ambient = irradiance;
                    log_startup(&format!(
                        "atmosphere: on (transmittance {}x{}, sky-view {}x{}, generated in {:.1}ms, sun elevation {:.1} deg, sun transmittance [{:.2}, {:.2}, {:.2}], sky irradiance [{:.3}, {:.3}, {:.3}])",
                        transmittance.width,
                        transmittance.height,
                        sky_view.width,
                        sky_view.height,
                        atmosphere_started.elapsed().as_secs_f32() * 1000.0,
                        sun_array[2].clamp(-1.0, 1.0).asin().to_degrees(),
                        atmosphere_sun_transmittance[0],
                        atmosphere_sun_transmittance[1],
                        atmosphere_sun_transmittance[2],
                        atmosphere_ambient[0],
                        atmosphere_ambient[1],
                        atmosphere_ambient[2]
                    ));
                    atmosphere_sky_view = Some(sky_view);
                    preview_atmosphere = Some(PreviewAtmosphere {
                        params: atmosphere,
                        cache,
                        sun_transmittance: atmosphere_sun_transmittance,
                        ambient: atmosphere_ambient,
                        cloud_base: None,
                    });
                }
                Err(error) => log_startup(&format!(
                    "atmosphere: off (LUT upload failed: {error}); analytic sky fallback"
                )),
            }
        }
        if let Some((fxaa_vertex, fxaa_fragment)) = fxaa_shaders {
            recorder.set_fxaa_shader(&device, fxaa_vertex, fxaa_fragment)?;
            recorder.set_fxaa_pass(forward.fxaa_pass());
        }
        if sky_enabled && let Some((sky_vertex, sky_fragment)) = sky_shaders {
            if let Some(parameters) = sky_parameters {
                log_startup(&format!("sky parameters: {parameters:?}"));
                recorder.set_sky_parameters(parameters);
            }
            recorder.set_sky_shader(&device, sky_vertex, sky_fragment)?;
            recorder.set_sky_pass(forward.sky_pass());
            log_startup("sky: pass configured");
        } else if sky_enabled {
            log_startup("sky: pipeline enabled but the shader pair is unavailable");
        }
        // The cloud shadow map is written by its own pass and sampled by the
        // forward pass. Both the sky parameters and the shadow parameters come
        // from the same material, so the visible clouds and their shadow agree.
        if volumetric_clouds {
            let Some((vertex, march, composite, shadow)) = cloud_shaders else {
                return Err(
                    "volumetric clouds are enabled but the cloud shader set is unavailable".into(),
                );
            };
            recorder.set_volumetric_cloud_shaders(
                &device,
                graphics_queue,
                vertex,
                march,
                composite,
                shadow,
            )?;
            recorder.set_volumetric_cloud_resources(
                forward.cloud_march_pass(),
                forward.cloud_composite_pass(),
                Some(forward.depth_resource()),
                forward.cloud_history_resource(),
                forward.cloud_output_resource(),
            );
            recorder.set_cloud_shadow_pass(forward.cloud_shadow_pass());
            if let Some(parameters) = sky_parameters {
                recorder.set_cloud_parameters(CloudParameters {
                    base_height: parameters.cloud_layer_height,
                    thickness: parameters.cloud_layer_thickness,
                    coverage: parameters.cloud_coverage,
                    albedo: parameters.cloud_color,
                    detail_erosion: parameters.cloud_detail.clamp(0.0, 1.0),
                    wind: [
                        parameters.cloud_wind[0] / parameters.cloud_noise_scale.max(1.0e-5),
                        parameters.cloud_wind[1] / parameters.cloud_noise_scale.max(1.0e-5),
                    ],
                    shadow_strength: parameters.cloud_shadow_strength,
                    shadow_region: parameters.cloud_shadow_region,
                    shadow_enabled: parameters.cloud_shadow_strength > 0.0,
                    sun_transmittance: atmosphere_sun_transmittance,
                    ambient_color: [
                        atmosphere_ambient[0] * 6.0,
                        atmosphere_ambient[1] * 6.0,
                        atmosphere_ambient[2] * 6.0,
                    ],
                    ambient_occlusion: 0.45,
                    ..CloudParameters::default()
                });
                if let Some(atmosphere) = preview_atmosphere.as_mut() {
                    atmosphere.cloud_base = Some(recorder.cloud_parameters());
                }
            }
            let cloud = recorder.cloud_parameters();
            log_startup(&format!(
                "clouds: volumetric (coverage {:.2}, layer {:.0}m/{:.0}m, extinction {:.3}, steps {}/{}, history {:.2}, shadow {:.2} over {:.0}m, shadow map {}x{})",
                cloud.coverage,
                cloud.base_height,
                cloud.thickness,
                cloud.extinction,
                cloud.march_steps,
                cloud.light_steps,
                cloud.history_weight,
                cloud.shadow_strength,
                cloud.shadow_region,
                resonate_render::pipeline::FORWARD_CLOUD_SHADOW_SIZE,
                resonate_render::pipeline::FORWARD_CLOUD_SHADOW_SIZE
            ));
        } else if clouds_enabled {
            match cloud_shadow_shaders {
                Some((vertex, fragment)) => {
                    recorder.set_cloud_shadow_shader(&device, vertex, fragment)?;
                    recorder.set_cloud_shadow_pass(forward.cloud_shadow_pass());
                    if let Some(parameters) = sky_parameters {
                        log_startup(&format!(
                            "clouds: on (coverage {:.2}, density {:.2}, layer {:.0}m/{:.0}m, wind [{:.3}, {:.3}] t={:.1}s, noise {:.4}, detail {:.2}, albedo [{:.2}, {:.2}, {:.2}], sun scatter {:.2}, horizon fade {:.2}, shadow strength {:.2}, shadow region {:.0}m, shadow map {}x{})",
                            parameters.cloud_coverage,
                            parameters.cloud_density,
                            parameters.cloud_layer_height,
                            parameters.cloud_layer_thickness,
                            parameters.cloud_wind[0],
                            parameters.cloud_wind[1],
                            parameters.cloud_time,
                            parameters.cloud_noise_scale,
                            parameters.cloud_detail,
                            parameters.cloud_color[0],
                            parameters.cloud_color[1],
                            parameters.cloud_color[2],
                            parameters.cloud_sun_scatter,
                            parameters.cloud_horizon_fade,
                            parameters.cloud_shadow_strength,
                            parameters.cloud_shadow_region,
                            resonate_render::pipeline::FORWARD_CLOUD_SHADOW_SIZE,
                            resonate_render::pipeline::FORWARD_CLOUD_SHADOW_SIZE
                        ));
                    } else {
                        log_startup("clouds: on (default parameters)");
                    }
                }
                None => {
                    return Err(
                        "clouds are enabled but the cloud shadow shader pair is unavailable".into(),
                    );
                }
            }
        }
        // Capture the sky into an environment map once, before the first frame
        // is recorded, so the surface shader never samples uninitialized data.
        // A failed capture leaves the analytic environment fallback enabled.
        if ssao_enabled {
            let Some((vertex, fragment, blur_vertex, blur)) = ssao_shaders else {
                return Err("ssao is enabled but the shader pair is unavailable".into());
            };
            recorder.set_ssao_shader(&device, vertex, fragment)?;
            recorder.set_ssao_blur_shader(&device, blur_vertex, blur)?;
            recorder.set_ssao_resources(
                Some(forward.depth_resource()),
                forward.ssao_raw_resource(),
                forward.ssao_resource(),
            );
            recorder.set_ssao_pass(forward.ssao_pass());
            recorder.set_ssao_blur_pass(forward.ssao_blur_pass());
            let parameters = recorder.ssao_parameters();
            log_startup(&format!(
                "ssao: on (radius {:.2}, bias {:.3}, intensity {:.2}, blur threshold {:.2}, half-res {}x{})",
                parameters.radius,
                parameters.bias,
                parameters.intensity,
                parameters.blur_depth_threshold,
                render_extent.width.div_ceil(2),
                render_extent.height.div_ceil(2)
            ));
        }
        if bloom_enabled {
            let Some((vertex, up_vertex, prefilter, down, up, composite)) = bloom_shaders else {
                return Err("bloom is enabled but the shader set is unavailable".into());
            };
            recorder
                .set_bloom_shaders(&device, vertex, up_vertex, prefilter, down, up, composite)?;
            recorder.set_bloom_resources(
                forward.bloom_mip_resources(),
                forward.bloom_up_resources(),
                forward.bloom_composite_resource(),
            );
            recorder.set_bloom_passes(
                forward.bloom_prefilter_pass(),
                forward.bloom_down_passes(),
                forward.bloom_up_passes(),
                forward.bloom_composite_pass(),
            );
            let parameters = recorder.bloom_parameters();
            log_startup(&format!(
                "bloom: on (threshold {:.2}, knee {:.2}, intensity {:.2}, upsample weight {:.2}, half/quarter/eighth mips)",
                parameters.threshold,
                parameters.knee,
                parameters.intensity,
                parameters.upsample_weight
            ));
        }
        if taa {
            let Some((motion_vertex, motion_fragment)) = motion_vector_shaders else {
                return Err(
                    "TAA is enabled but the motion-vector shader pair is unavailable".into(),
                );
            };
            let Some((taa_vertex, taa_fragment)) = taa_shaders else {
                return Err("TAA is enabled but the TAA shader pair is unavailable".into());
            };
            recorder.set_motion_vector_shader(&device, motion_vertex, motion_fragment)?;
            recorder.set_motion_vector_pass(forward.motion_vector_pass());
            recorder.set_taa_shader(&device, taa_vertex, taa_fragment)?;
            recorder.set_taa_pass(forward.taa_pass());
            recorder.set_taa_resources(
                forward.hdr_scene_color_resource(),
                forward.motion_vector_resource(),
                forward.taa_history_resource(),
            );
            recorder.set_scene_color_resource(forward.taa_output_resource());
            log_startup(
                "taa: pass configured (history/output ping-pong, blend 0.015/0.100, clamp gamma 1.00)",
            );
        }
        if forward.point_shadows_enabled() {
            recorder.set_point_shadow_pass(forward.point_shadow_pass());
            recorder.set_point_shadow_resource(forward.point_shadow_atlas_resource());
            recorder.set_point_shadow_settings(PointShadowSettings {
                enabled: true,
                max_lights: PREVIEW_POINT_SHADOW_MAX_LIGHTS,
                face_resolution: PREVIEW_POINT_SHADOW_FACE_RESOLUTION,
            });
            let settings = recorder.point_shadow_settings();
            log_startup(&format!(
                "point shadows: on ({} lights, 3x2 atlas of {} texel faces)",
                settings.max_lights, settings.face_resolution
            ));
        }
        let mut sky_environment = None;
        if let Some(shaders) = sky_environment_shaders {
            let desc = SkyEnvironmentDesc::for_quality(quality);
            match SkyEnvironmentCapture::new(
                &device,
                &shaders.vertex,
                &shaders.capture_fragment,
                &shaders.prefilter_vertex,
                &shaders.prefilter_fragment,
                desc,
            ) {
                Ok(mut capture) => {
                    if let Some(sky_view) = atmosphere_sky_view.as_ref() {
                        capture.set_atmosphere_luts(
                            &device,
                            graphics_queue,
                            transmittance_texture(),
                            sky_view,
                        )?;
                    }
                    capture.set_parameters(recorder.sky_parameters());
                    let environment_view = environment_capture_view(
                        render_extent.width,
                        render_extent.height,
                        initial_sun_direction,
                    )?;
                    match capture.capture(&device, graphics_queue, &environment_view) {
                        Ok(environment) => {
                            recorder.set_sky_environment(&device, environment.texture)?;
                            log_startup(&format!(
                                "ibl: on (equirect {}x{}, {} mips, startup capture)",
                                environment.width, environment.height, environment.mip_levels
                            ));
                        }
                        Err(error) => log_startup(&format!(
                            "ibl: off (environment capture failed: {error}); analytic environment fallback"
                        )),
                    }
                    sky_environment = Some(capture);
                }
                Err(error) => log_startup(&format!(
                    "ibl: off (environment capture setup failed: {error}); analytic environment fallback"
                )),
            }
        }
        if has_compute_shader
            || has_shadow
            || present_blit
            || fxaa
            || sky_enabled
            || clouds_enabled
            || ssao_enabled
        {
            recorder.set_scene_viewport(render_extent);
        }
        recorder.upload_mesh(&device, PREVIEW_MESH_ASSET_ID, &mesh)?;
        let mut scene = PreviewScene::new(
            render_extent.width,
            render_extent.height,
            initial_sun_direction,
        )?;
        let mut targets = RenderTargets::new(&forward, format);
        let (mut target_bindings, _) = targets.create(&device, &mut recorder, render_extent)?;
        if let Some(resource) = forward.shadow_map_resource()
            && let Some(texture) = recorder.shadow_map_texture()
        {
            target_bindings.insert(resource, GpuResource::Texture(texture));
        }
        if let Some(resource) = forward.cloud_shadow_resource()
            && let Some(texture) = recorder.cloud_shadow_texture()
        {
            target_bindings.insert(resource, GpuResource::Texture(texture));
        }
        let mut frame_loop = RenderFrameLoop::new(
            &device,
            presenter,
            graph,
            &plan,
            &resolution,
            target_bindings,
            forward.present_resource(),
        )?;
        if dynamic_resolution {
            // Timestamp queries give the best feedback, but devices that never
            // publish a sample still get interval-based feedback instead of a
            // permanently static render scale.
            match frame_loop.enable_gpu_timing(&device, 2) {
                Ok(()) => log_startup(&format!(
                    "gpu timing: on ({render_scale:.2} render scale feedback)"
                )),
                Err(error) => log_startup(&format!(
                    "gpu timing: off ({error}); dynamic resolution falls back to frame intervals"
                )),
            }
        } else {
            // Per-pass budgets need timestamp queries even without dynamic
            // resolution; a failure only disables the summary.
            match frame_loop.enable_gpu_timing(&device, 2) {
                Ok(()) => log_startup("gpu timing: on (per-pass frame budget)"),
                Err(error) => log_startup(&format!(
                    "gpu timing: off ({error}); no per-pass GPU summary"
                )),
            }
        }
        let mut data_recorder = NoopDataRecorder;

        let outcome = run_event_loop(
            platform,
            &device,
            &mut frame_loop,
            graphics_queue,
            graph,
            &mut recorder,
            &mut scene,
            &mut data_recorder,
            forward.shadow_map_resource(),
            &mut targets,
            render_scale,
            dynamic_resolution,
            options.target_fps,
            options.frames,
            &mut preview_atmosphere,
            &mut sky_environment,
            preview_sun,
        );

        let mut first_cleanup_error: Option<Box<dyn Error>> = None;
        let mut record_cleanup = |result: Result<(), Box<dyn Error>>| {
            if let Err(error) = result
                && first_cleanup_error.is_none()
            {
                first_cleanup_error = Some(error);
            }
        };
        // Drain pending frames first so cached commands no longer reference the
        // TAA descriptors before their binding sets are released.
        record_cleanup(
            frame_loop
                .finish_pending_frames(&device)
                .map_err(|error| Box::new(error) as Box<dyn Error>),
        );
        record_cleanup(
            recorder
                .release_taa_sources(&device)
                .map_err(|error| Box::new(error) as Box<dyn Error>),
        );
        record_cleanup(
            frame_loop
                .destroy(&device, &mut recorder)
                .map_err(|error| Box::new(error) as Box<dyn Error>),
        );
        if let Some(path) = &pipeline_cache_path {
            match recorder.pipeline_cache_data(&device) {
                Ok(data) => {
                    let blob = PipelineCacheBlob::for_device(&device, data);
                    match blob.save(path) {
                        Ok(()) => println!(
                            "saved pipeline cache: {} bytes to {}",
                            blob.data.len(),
                            path.display()
                        ),
                        Err(error) => {
                            eprintln!("failed to save pipeline cache {}: {error}", path.display())
                        }
                    }
                }
                Err(error) => {
                    eprintln!("failed to read pipeline cache data before saving: {error}")
                }
            }
        }
        record_cleanup(
            recorder
                .destroy(&device)
                .map_err(|error| Box::new(error) as Box<dyn Error>),
        );
        // The environment texture is still referenced by the surface binding
        // sets, so it is released only after the recorder destroyed them.
        if let Some(capture) = sky_environment {
            record_cleanup(
                capture
                    .destroy(&device)
                    .map_err(|error| Box::new(error) as Box<dyn Error>),
            );
        }
        record_cleanup(targets.destroy(&device));
        record_cleanup(
            device
                .destroy_queue(graphics_queue)
                .map_err(|error| Box::new(error) as Box<dyn Error>),
        );
        for diagnostic in device.drain_diagnostics() {
            eprintln!(
                "RHI diagnostic ({:?}): {}",
                diagnostic.severity, diagnostic.message
            );
        }
        if let Some(vulkan) = resonate_rhi_vulkan::vulkan_instance(&instance)
            && let Some(report) = vulkan.validation_report()
            && (report.error_count() > 0 || report.warning_count() > 0)
        {
            eprintln!(
                "Vulkan validation report: errors={} warnings={} last={:?}",
                report.error_count(),
                report.warning_count(),
                report.last_message()
            );
        }
        outcome?;
        if let Some(error) = first_cleanup_error {
            return Err(error);
        }
        Ok(())
    }

    fn scaled_viewport(width: u32, height: u32, scale: f32) -> ViewportExtent {
        ViewportExtent {
            width: ((width as f32 * scale).round() as u32).clamp(1, width.max(1)),
            height: ((height as f32 * scale).round() as u32).clamp(1, height.max(1)),
        }
    }

    /// Half-resolution cloud history/output extent, rounded up to match the
    /// graph's `ViewportScale { numerator: 1, denominator: 2 }` resolution.
    pub(super) fn cloud_target_extent(extent: ViewportExtent) -> ViewportExtent {
        ViewportExtent {
            width: extent.width.div_ceil(2).max(1),
            height: extent.height.div_ceil(2).max(1),
        }
    }

    fn create_render_target(
        device: &Device,
        width: u32,
        height: u32,
        format: TextureFormat,
    ) -> Result<TextureHandle, Box<dyn Error>> {
        Ok(device.create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width,
            height,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })?)
    }

    /// Cheap capability probe for each color path.
    ///
    /// `Hdr` needs a half-float attachment that is also sampleable with linear
    /// filtering plus an sRGB output format, because the tonemap pass relies on
    /// the swapchain encoding for the final OETF. `LdrTonemapped` needs the
    /// inline LDR shader variant and an sRGB output (same OETF reason). `LdrDirect`
    /// only needs a color attachment.
    fn color_pipeline_supported(
        device: &Device,
        format: TextureFormat,
        has_tonemap: bool,
        has_forward_ldr: bool,
        pipeline: ColorPipeline,
    ) -> bool {
        let srgb_output = matches!(
            format,
            TextureFormat::Bgra8UnormSrgb | TextureFormat::Rgba8UnormSrgb
        );
        match pipeline {
            ColorPipeline::Hdr => {
                let features = device
                    .caps()
                    .format_features
                    .get(TextureFormat::Rgba16Float);
                has_tonemap
                    && srgb_output
                    && features.color_attachment
                    && features.sampled
                    && features.linear_filter
            }
            ColorPipeline::LdrTonemapped => has_forward_ldr && srgb_output,
            ColorPipeline::LdrDirect => true,
        }
    }

    /// Pick the color output path and explain the choice in the log.
    ///
    /// `Auto` keeps discrete GPUs on the HDR path and low-end device classes on
    /// the inline LDR path; explicit requests fall back along the same ladder
    /// instead of silently changing behaviour.
    fn resolve_color_pipeline(
        device: &Device,
        format: TextureFormat,
        device_type: DeviceType,
        quality: ForwardQuality,
        has_tonemap: bool,
        has_forward_ldr: bool,
        requested: ColorPipelineRequest,
    ) -> ColorPipeline {
        let supported = |pipeline| {
            color_pipeline_supported(device, format, has_tonemap, has_forward_ldr, pipeline)
        };
        let preferred = if device_type == DeviceType::DiscreteGpu && quality == ForwardQuality::Main
        {
            ColorPipeline::Hdr
        } else {
            ColorPipeline::LdrTonemapped
        };
        let ladder = if preferred == ColorPipeline::Hdr {
            [
                ColorPipeline::Hdr,
                ColorPipeline::LdrTonemapped,
                ColorPipeline::LdrDirect,
            ]
        } else {
            [
                ColorPipeline::LdrTonemapped,
                ColorPipeline::Hdr,
                ColorPipeline::LdrDirect,
            ]
        };
        let requested_pipeline = match requested {
            ColorPipelineRequest::Auto => preferred,
            ColorPipelineRequest::Hdr => ColorPipeline::Hdr,
            ColorPipelineRequest::Ldr => ColorPipeline::LdrTonemapped,
            ColorPipelineRequest::LdrDirect => ColorPipeline::LdrDirect,
        };
        let start = ladder
            .iter()
            .position(|candidate| *candidate == requested_pipeline)
            .unwrap_or(0);
        let selected = ladder[start..]
            .iter()
            .copied()
            .find(|candidate| supported(*candidate))
            .unwrap_or(ColorPipeline::LdrDirect);
        let reason = if selected == requested_pipeline {
            if requested == ColorPipelineRequest::Auto {
                format!("auto, {device_type:?} {quality:?}")
            } else {
                "requested".to_string()
            }
        } else {
            format!(
                "{requested_pipeline:?} unsupported, fell back from {device_type:?} {quality:?}"
            )
        };
        let note = if selected == ColorPipeline::LdrDirect {
            "; no tone mapping, highlights clip"
        } else {
            ""
        };
        log_startup(&format!(
            "color pipeline: {} ({reason}{note})",
            color_name(selected)
        ));
        selected
    }

    fn color_name(pipeline: ColorPipeline) -> &'static str {
        match pipeline {
            ColorPipeline::Hdr => "hdr",
            ColorPipeline::LdrTonemapped => "ldr-tonemapped",
            ColorPipeline::LdrDirect => "ldr-direct",
        }
    }

    /// Convert the sky material definition into renderer sky tunables.
    ///
    /// Parameters not present in the material keep the renderer defaults so a
    /// minimal `.rmat` remains valid; malformed values are rejected instead of
    /// silently falling back.
    pub(super) fn sky_parameters_from_material(
        definition: &MaterialDefinition,
    ) -> Result<SkyParameters, String> {
        if definition.shader.model != "sky" {
            return Err(format!(
                "sky material must use shader model 'sky', found '{}'",
                definition.shader.model
            ));
        }
        let scalar = |name: &str, default: f32| -> Result<f32, String> {
            match definition.parameters.get(name) {
                None => Ok(default),
                Some(parameter) => match &parameter.value {
                    MaterialValue::Scalar(value) if value.is_finite() => Ok(*value),
                    _ => Err(format!(
                        "sky material parameter '{name}' must be a finite scalar"
                    )),
                },
            }
        };
        let color = |name: &str, default: [f32; 3]| -> Result<[f32; 3], String> {
            match definition.parameters.get(name) {
                None => Ok(default),
                Some(parameter) => match &parameter.value {
                    MaterialValue::Color([r, g, b, _])
                    | MaterialValue::Float4([r, g, b, _])
                    | MaterialValue::Float3([r, g, b])
                        if r.is_finite() && g.is_finite() && b.is_finite() =>
                    {
                        Ok([*r, *g, *b])
                    }
                    _ => Err(format!(
                        "sky material parameter '{name}' must be a finite color"
                    )),
                },
            }
        };
        let defaults = SkyParameters::default();
        // Cloud parameters are optional so a pre-cloud `.rmat` keeps the
        // documented cloud-free defaults.
        Ok(SkyParameters {
            sun_angular_radius: scalar("sunAngularRadius", defaults.sun_angular_radius)?,
            sun_disk_intensity: scalar("sunDiskIntensity", defaults.sun_disk_intensity)?,
            glow_intensity: scalar("glowIntensity", defaults.glow_intensity)?,
            glow_exponent: scalar("glowExponent", defaults.glow_exponent)?,
            wide_glow_intensity: scalar("wideGlowIntensity", defaults.wide_glow_intensity)?,
            wide_glow_exponent: scalar("wideGlowExponent", defaults.wide_glow_exponent)?,
            star_intensity: scalar("starIntensity", defaults.star_intensity)?,
            intensity: scalar("intensity", defaults.intensity)?,
            zenith_multiplier: color("zenithMultiplier", defaults.zenith_multiplier)?,
            horizon_multiplier: color("horizonMultiplier", defaults.horizon_multiplier)?,
            ground_multiplier: color("groundMultiplier", defaults.ground_multiplier)?,
            cloud_enabled: scalar("cloudEnabled", 0.0)? > 0.5,
            cloud_coverage: scalar("cloudCoverage", defaults.cloud_coverage)?,
            cloud_density: scalar("cloudDensity", defaults.cloud_density)?,
            cloud_layer_height: scalar("cloudLayerHeight", defaults.cloud_layer_height)?,
            cloud_layer_thickness: scalar("cloudLayerThickness", defaults.cloud_layer_thickness)?,
            cloud_wind: [
                scalar("cloudWindX", defaults.cloud_wind[0])?,
                scalar("cloudWindZ", defaults.cloud_wind[1])?,
            ],
            cloud_time: scalar("cloudTime", defaults.cloud_time)?,
            cloud_noise_scale: scalar("cloudNoiseScale", defaults.cloud_noise_scale)?,
            cloud_detail: scalar("cloudDetail", defaults.cloud_detail)?,
            cloud_color: color("cloudColor", defaults.cloud_color)?,
            cloud_sun_scatter: scalar("cloudSunScatter", defaults.cloud_sun_scatter)?,
            cloud_horizon_fade: scalar("cloudHorizonFade", defaults.cloud_horizon_fade)?,
            cloud_shadow_strength: scalar("cloudShadowStrength", defaults.cloud_shadow_strength)?,
            cloud_shadow_region: scalar("cloudShadowRegion", defaults.cloud_shadow_region)?,
            atmosphere_enabled: scalar("atmosphereEnabled", 0.0)? > 0.5,
            atmosphere_intensity: scalar("atmosphereIntensity", defaults.atmosphere_intensity)?,
            atmosphere_height: scalar("atmosphereHeight", defaults.atmosphere_height)?,
        })
    }

    /// Emit a startup line to stdout and Android logcat so device runs show
    /// the selected pipeline, sky and IBL paths even without a console.
    fn log_startup(message: &str) {
        println!("{message}");
        #[cfg(target_os = "android")]
        resonate_platform::android_log(
            resonate_platform::ANDROID_LOG_INFO,
            "ResonateSmoke",
            message,
        );
    }

    /// Decide whether the procedural-sky pass runs.
    ///
    /// `Auto` and `Basic` require the sky shader assets; an explicit off keeps
    /// the previous clear-colour background for A/B comparison.
    fn resolve_sky(has_sky: bool, requested: SkyMode) -> bool {
        match requested {
            SkyMode::Off => {
                log_startup("sky: off (--sky off)");
                false
            }
            SkyMode::Auto | SkyMode::Basic if !has_sky => {
                log_startup(&format!(
                    "sky: off (sky shader/material assets unavailable, requested {requested:?})"
                ));
                false
            }
            SkyMode::Auto => {
                log_startup("sky: basic (auto, procedural gradient + solar disk)");
                true
            }
            SkyMode::Basic => {
                log_startup("sky: basic (requested, procedural gradient + solar disk)");
                true
            }
        }
    }

    /// Build the view used by the one-shot environment capture.
    ///
    /// Only the sun and the camera position reach the captured radiance, so the
    /// view does not need scene items. Reusing the preview camera transform and
    /// directional light keeps the environment consistent with the visible sky.
    fn environment_capture_view(
        width: u32,
        height: u32,
        sun_direction: Vec3,
    ) -> Result<RenderView, Box<dyn Error>> {
        let aspect = width.max(1) as f32 / height.max(1) as f32;
        let view = look_at_rh_zup(PREVIEW_CAMERA_EYE, PREVIEW_CAMERA_TARGET, PREVIEW_CAMERA_UP)?;
        let projection = perspective_rh_reverse_z(45.0f32.to_radians(), aspect, 0.1, Some(100.0))?;
        Ok(RenderView {
            view_id: 0,
            view_proj: projection * view,
            world_position: PREVIEW_CAMERA_EYE,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            items: Vec::new(),
            shadow_casters: Vec::new(),
            lights: vec![RenderLight::Directional {
                direction: sun_direction,
                color: Vec3::new(1.0, 0.95, 0.9),
                intensity: 1.25,
            }],
            previous_view_proj: projection * view,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
        })
    }

    /// Decide whether the captured-environment IBL path runs.
    ///
    /// The capture reuses the procedural sky, so IBL requires the sky pass to
    /// be on. A missing capture/prefilter shader or a device that cannot render
    /// and filter a half-float attachment falls back to the analytic
    /// environment inside the surface shader.
    fn resolve_ibl(
        sky_enabled: bool,
        requested: IblMode,
        has_capture_assets: bool,
        format_supported: bool,
    ) -> bool {
        match requested {
            IblMode::Off => {
                log_startup("ibl: off (--ibl off, analytic environment fallback)");
                false
            }
            IblMode::Auto if !sky_enabled => {
                log_startup("ibl: off (procedural sky is disabled)");
                false
            }
            IblMode::Auto if !has_capture_assets => {
                log_startup(
                    "ibl: off (environment capture or prefilter shader assets unavailable)",
                );
                false
            }
            IblMode::Auto if !format_supported => {
                log_startup(
                    "ibl: off (Rgba16Float capture needs color attachment + sampled + linear filtering)",
                );
                false
            }
            IblMode::Auto => true,
        }
    }

    /// Decide whether clouds run and whether they use the volumetric path.
    ///
    /// Returns `(clouds_enabled, volumetric)`. The volumetric path needs the
    /// HDR depth-prepass topology, a filterable half-float target, the cloud
    /// shader assets and the main/high tier. `Auto` enables it on discrete GPUs
    /// and keeps clouds off elsewhere; `On` and `Volumetric` fall back to the
    /// 2.5D layer; `Layered` always uses the 2.5D layer. The sky pass must be on
    /// for either path, and an explicit off always wins.
    #[allow(clippy::too_many_arguments)]
    fn resolve_clouds(
        requested: CloudMode,
        sky_enabled: bool,
        has_layered_assets: bool,
        has_volumetric_assets: bool,
        hdr_path: bool,
        targets_supported: bool,
        device_type: DeviceType,
        quality: ForwardQuality,
    ) -> (bool, bool) {
        let can_volumetric = has_volumetric_assets
            && hdr_path
            && targets_supported
            && matches!(quality, ForwardQuality::Main | ForwardQuality::High);
        match requested {
            CloudMode::Off => {
                log_startup("clouds: off (--clouds off)");
                (false, false)
            }
            _ if !sky_enabled => {
                log_startup("clouds: off (procedural sky is disabled)");
                (false, false)
            }
            CloudMode::Layered => {
                if has_layered_assets {
                    log_startup("clouds: on (2.5D layer + cloud shadow map)");
                    (true, false)
                } else {
                    log_startup("clouds: off (2.5D cloud shadow shader assets unavailable)");
                    (false, false)
                }
            }
            CloudMode::Auto => {
                if device_type == DeviceType::DiscreteGpu
                    && matches!(quality, ForwardQuality::Main | ForwardQuality::High)
                    && can_volumetric
                {
                    log_startup("clouds: volumetric (auto for DiscreteGpu Main/High tier)");
                    (true, true)
                } else {
                    log_startup(&format!(
                        "clouds: off (auto for {device_type:?} {quality:?})"
                    ));
                    (false, false)
                }
            }
            CloudMode::On => {
                if can_volumetric {
                    log_startup("clouds: volumetric (requested)");
                    (true, true)
                } else if has_layered_assets {
                    log_startup("clouds: on (requested, 2.5D fallback)");
                    (true, false)
                } else {
                    log_startup("clouds: off (no cloud shader assets available)");
                    (false, false)
                }
            }
            CloudMode::Volumetric => {
                if can_volumetric {
                    log_startup("clouds: volumetric (requested)");
                    (true, true)
                } else {
                    let reason = if !has_volumetric_assets {
                        "cloud shader assets unavailable"
                    } else if !hdr_path {
                        "requires the HDR path"
                    } else if !targets_supported {
                        "Rgba16Float attachment/sampling or depth sampling unsupported"
                    } else {
                        "requires the Main/High tier"
                    };
                    log_startup(&format!(
                        "clouds: volumetric unavailable ({reason}); falling back to 2.5D"
                    ));
                    if has_layered_assets {
                        (true, false)
                    } else {
                        log_startup("clouds: off (2.5D cloud shadow shader assets unavailable)");
                        (false, false)
                    }
                }
            }
        }
    }

    /// Decide whether LDR antialiasing can run on this device and output
    /// chain. FXAA samples the LDR target with linear filtering, so the
    /// swapchain format must be filterable.
    ///
    /// `Auto` disables FXAA on the low-end tier: the fullscreen multi-tap pass
    /// costs more than the tier's remaining budget and the scaled render target
    /// already hides some aliasing behind the present blit.
    /// Decide whether the half-resolution SSAO pair runs.
    ///
    /// SSAO reads prepass depth, so it requires the depth-prepass path, a
    /// sampleable depth format and an R8Unorm render target. `Auto` enables it
    /// on discrete-GPU main/high tiers only; every unsupported request degrades
    /// to off with a logged reason instead of changing the topology.
    fn resolve_ssao(
        requested: SsaoMode,
        has_assets: bool,
        targets_supported: bool,
        depth_prepass: bool,
        device_type: DeviceType,
        quality: ForwardQuality,
    ) -> bool {
        match requested {
            SsaoMode::Off => {
                log_startup("ssao: off (--ssao off)");
                false
            }
            _ if !depth_prepass => {
                log_startup("ssao: off (requires the depth-prepass path)");
                false
            }
            _ if !targets_supported => {
                log_startup("ssao: off (depth sampling or R8Unorm color attachment unsupported)");
                false
            }
            _ if !has_assets => {
                log_startup("ssao: off (SSAO shader assets unavailable)");
                false
            }
            SsaoMode::On => {
                log_startup("ssao: on (requested, half-resolution AO + depth-aware blur)");
                true
            }
            SsaoMode::Auto => {
                if device_type == DeviceType::DiscreteGpu
                    && matches!(quality, ForwardQuality::Main | ForwardQuality::High)
                {
                    log_startup("ssao: on (auto for DiscreteGpu Main/High tier, half resolution)");
                    true
                } else {
                    log_startup(&format!("ssao: off (auto for {device_type:?} {quality:?})"));
                    false
                }
            }
        }
    }

    /// Decide whether the HDR bloom chain runs.
    ///
    /// Bloom resolves half-float scene color before tone mapping; LDR paths
    /// never build it. `Auto` enables it on discrete-GPU main/high tiers only,
    /// every unsupported request degrades to off with a logged reason.
    fn resolve_bloom(
        requested: BloomMode,
        has_assets: bool,
        targets_supported: bool,
        hdr: bool,
        device_type: DeviceType,
        quality: ForwardQuality,
    ) -> bool {
        match requested {
            BloomMode::Off => {
                log_startup("bloom: off (--bloom off)");
                false
            }
            _ if !hdr => {
                log_startup("bloom: off (requires the HDR scene-color path)");
                false
            }
            _ if !targets_supported => {
                log_startup("bloom: off (Rgba16Float render targets unsupported)");
                false
            }
            _ if !has_assets => {
                log_startup("bloom: off (bloom shader assets unavailable)");
                false
            }
            BloomMode::On => {
                log_startup("bloom: on (requested, 3-level HDR chain + tonemap composite)");
                true
            }
            BloomMode::Auto => {
                if device_type == DeviceType::DiscreteGpu
                    && matches!(quality, ForwardQuality::Main | ForwardQuality::High)
                {
                    log_startup("bloom: on (auto for DiscreteGpu HDR Main/High tier)");
                    true
                } else {
                    log_startup(&format!(
                        "bloom: off (auto for {device_type:?} {quality:?})"
                    ));
                    false
                }
            }
        }
    }

    fn resolve_point_shadows(
        requested: PointShadowMode,
        has_assets: bool,
        targets_supported: bool,
        device_type: DeviceType,
        quality: ForwardQuality,
    ) -> bool {
        match requested {
            PointShadowMode::Off => {
                log_startup("point shadows: off (--point-shadows off)");
                false
            }
            _ if !targets_supported => {
                log_startup("point shadows: off (depth attachment/sampled depth unsupported)");
                false
            }
            _ if !has_assets => {
                log_startup("point shadows: off (shadow shader assets unavailable)");
                false
            }
            PointShadowMode::On => {
                log_startup("point shadows: on (requested, 3x2 atlas of 256 texel faces)");
                true
            }
            PointShadowMode::Auto => {
                if device_type == DeviceType::DiscreteGpu
                    && matches!(quality, ForwardQuality::Main | ForwardQuality::High)
                {
                    log_startup("point shadows: on (auto for DiscreteGpu Main/High tier)");
                    true
                } else {
                    log_startup(&format!(
                        "point shadows: off (auto for {device_type:?} {quality:?})"
                    ));
                    false
                }
            }
        }
    }

    /// Pick at most one antialiasing path and log why.
    ///
    /// TAA needs HDR scene color, prepass depth, the motion-vector and TAA
    /// shaders, and filterable half-float targets. Auto selects it only on a
    /// discrete GPU's Main/High tier; explicit `--aa taa` may use it on any
    /// device that has the required topology. FXAA stays a post-tonemap
    /// fallback and is never combined with TAA.
    #[allow(clippy::too_many_arguments)]
    fn resolve_antialias(
        device: &Device,
        format: TextureFormat,
        has_fxaa: bool,
        has_motion_vector: bool,
        has_taa: bool,
        taa_targets_supported: bool,
        color_pipeline: ColorPipeline,
        depth_prepass: bool,
        requested: AntialiasMode,
        device_type: DeviceType,
        quality: ForwardQuality,
    ) -> (bool, bool) {
        let taa_reason = if !depth_prepass {
            Some("requires the depth-prepass path")
        } else if color_pipeline != ColorPipeline::Hdr {
            Some("requires the HDR scene-color path")
        } else if !has_motion_vector || !has_taa {
            Some("motion-vector or TAA shader assets unavailable")
        } else if !taa_targets_supported {
            Some("Rg16Float motion target or Rgba16Float history targets unsupported")
        } else {
            None
        };
        let fxaa_features = device.caps().format_features.get(format);
        let fxaa_format_ok = fxaa_features.sampled && fxaa_features.linear_filter;
        let fxaa_reason = if !has_fxaa {
            Some("fxaa shader assets unavailable")
        } else if !fxaa_format_ok {
            Some("swapchain format is not linearly filterable")
        } else {
            None
        };
        let log_fxaa_off = |reason: &str| println!("fxaa: off ({reason})");
        match requested {
            AntialiasMode::None => {
                println!("aa: off (--aa off/none)");
                log_fxaa_off("antialiasing disabled");
                (false, false)
            }
            AntialiasMode::Fxaa => {
                if let Some(reason) = fxaa_reason {
                    log_fxaa_off(reason);
                    (false, false)
                } else {
                    println!("fxaa: on (requested)");
                    (false, true)
                }
            }
            AntialiasMode::Taa => {
                if let Some(reason) = taa_reason {
                    println!("taa: off ({reason})");
                    if let Some(fxaa_reason) = fxaa_reason {
                        log_fxaa_off(&format!("fallback unavailable: {fxaa_reason}"));
                        (false, false)
                    } else {
                        println!("fxaa: on (fallback for unavailable taa)");
                        (false, true)
                    }
                } else {
                    println!(
                        "taa: on (requested, Halton 2/3 jitter, motion-vector prepass, render-resolution history)"
                    );
                    log_fxaa_off("taa selected; never combined");
                    (true, false)
                }
            }
            AntialiasMode::Auto => {
                let auto_taa = taa_reason.is_none()
                    && device_type == DeviceType::DiscreteGpu
                    && matches!(quality, ForwardQuality::Main | ForwardQuality::High);
                if auto_taa {
                    println!("taa: on (auto for {device_type:?} {quality:?} HDR depth-prepass)");
                    log_fxaa_off("taa selected; never combined");
                    return (true, false);
                }
                if let Some(reason) = taa_reason {
                    println!("taa: off ({reason}; auto for {device_type:?} {quality:?})");
                } else {
                    println!("taa: off (auto for {device_type:?} {quality:?})");
                }
                let auto_fxaa = device_type == DeviceType::DiscreteGpu
                    && matches!(quality, ForwardQuality::Main | ForwardQuality::High);
                if !auto_fxaa {
                    log_fxaa_off(&format!("auto for {device_type:?} {quality:?}"));
                    (false, false)
                } else if let Some(reason) = fxaa_reason {
                    log_fxaa_off(reason);
                    (false, false)
                } else {
                    println!("fxaa: on (auto fallback for {device_type:?} {quality:?})");
                    (false, true)
                }
            }
        }
    }

    /// Resolve cascade count, map resolution, and atlas constraints.
    ///
    /// Quality defaults are Low 2x1024, Main 3x2048, and High 4x2048. CLI
    /// overrides are clamped so the packed horizontal atlas fits inside the
    /// device's maximum 2D texture dimension. The returned flag controls
    /// whether the directional shadow pass is inserted at all.
    fn resolve_csm_settings(
        device: &Device,
        quality: ForwardQuality,
        has_shadow: bool,
        options: &PreviewOptions,
    ) -> (CsmSettings, bool) {
        let mut csm = CsmSettings::for_quality(quality);
        let directional_shadow =
            has_shadow && !matches!(options.shadow_cascades, ShadowCascadesOption::Off);
        if let ShadowCascadesOption::Count(count) = options.shadow_cascades {
            csm.cascade_count = count;
        }
        if let Some(size) = options.shadow_map_size {
            csm.map_resolution = size;
        }
        csm = csm.normalized();
        let max_dimension = device.caps().limits.max_texture_2d_size.max(1);
        let requested_atlas = csm.atlas_width();
        while directional_shadow && csm.atlas_width() > max_dimension {
            if csm.map_resolution > 1024 {
                csm.map_resolution = if csm.map_resolution > 2048 {
                    2048
                } else {
                    1024
                };
            } else if csm.cascade_count > 2 {
                csm.cascade_count -= 1;
            } else {
                break;
            }
        }
        csm = csm.normalized();
        if !directional_shadow {
            // Keep a small placeholder atlas for the forward shader's bound
            // shadow descriptor when no shadow pass will write the full atlas.
            csm = CsmSettings::for_quality(ForwardQuality::Low);
        }
        if !has_shadow {
            println!("csm: off (shadow shader assets unavailable)");
        } else if !directional_shadow {
            println!("csm: off (--shadow-cascades off)");
        } else {
            let clamp_note = if requested_atlas != csm.atlas_width() {
                format!(
                    ", atlas clamped from {requested_atlas} to {} for max texture {max_dimension}",
                    csm.atlas_width()
                )
            } else {
                String::new()
            };
            println!(
                "csm: {} cascades x {} (atlas {}x{}, max distance {:.1}m, overlap {:.2}, log blend {:.2}{clamp_note})",
                csm.cascade_count,
                csm.map_resolution,
                csm.atlas_width(),
                csm.map_resolution,
                csm.max_distance,
                csm.overlap,
                csm.log_blend
            );
        }
        (csm, directional_shadow)
    }

    /// External render targets that sit between the forward pass and the
    /// swapchain: HDR scene color, the LDR scene color and the FXAA output.
    /// They are rebuilt together whenever the render resolution changes.
    struct RenderTargets {
        hdr_resource: Option<ResourceId>,
        scene_color_resource: Option<ResourceId>,
        fxaa_resource: Option<ResourceId>,
        taa_history_resource: Option<ResourceId>,
        taa_output_resource: Option<ResourceId>,
        cloud_history_resource: Option<ResourceId>,
        cloud_output_resource: Option<ResourceId>,
        fxaa: bool,
        taa: bool,
        present_blit: bool,
        bloom: bool,
        format: TextureFormat,
        hdr: Option<TextureHandle>,
        scene_color: Option<TextureHandle>,
        fxaa_target: Option<TextureHandle>,
        taa_history: Option<TextureHandle>,
        taa_output: Option<TextureHandle>,
        cloud_history: Option<TextureHandle>,
        cloud_output: Option<TextureHandle>,
        /// False on the first frame after target creation: history/output
        /// resources bind the freshly created pair; each presented frame flips
        /// the pair so the previous output becomes the next history sample.
        taa_swapped: bool,
        cloud_swapped: bool,
    }

    impl RenderTargets {
        fn new(pipeline: &ForwardPipeline, format: TextureFormat) -> Self {
            let config = pipeline.config();
            Self {
                hdr_resource: pipeline.hdr_scene_color_resource(),
                scene_color_resource: pipeline.scene_color_resource(),
                fxaa_resource: pipeline.fxaa_color_resource(),
                taa_history_resource: pipeline.taa_history_resource(),
                taa_output_resource: pipeline.taa_output_resource(),
                cloud_history_resource: pipeline.cloud_history_resource(),
                cloud_output_resource: pipeline.cloud_output_resource(),
                fxaa: config.fxaa,
                taa: pipeline.taa_enabled(),
                present_blit: config.present_blit,
                bloom: config.bloom,
                format,
                hdr: None,
                scene_color: None,
                fxaa_target: None,
                taa_history: None,
                taa_output: None,
                cloud_history: None,
                cloud_output: None,
                taa_swapped: false,
                cloud_swapped: false,
            }
        }

        fn has_external_targets(&self) -> bool {
            self.hdr_resource.is_some()
                || self.scene_color_resource.is_some()
                || self.fxaa_resource.is_some()
                || self.taa_history_resource.is_some()
                || self.taa_output_resource.is_some()
                || self.cloud_history_resource.is_some()
                || self.cloud_output_resource.is_some()
        }

        /// Whether the volumetric cloud history pair rotates between frames.
        fn has_cloud_history(&self) -> bool {
            self.cloud_history_resource.is_some() && self.cloud_output_resource.is_some()
        }

        /// Create the targets for `extent` and point the recorder at them.
        ///
        /// Returns the resource bindings for the frame loop together with the
        /// previous textures, which the caller destroys only after the frame
        /// loop has switched to the new resolution.
        #[allow(clippy::type_complexity)]
        fn create(
            &mut self,
            device: &Device,
            recorder: &mut ForwardSceneRenderer,
            extent: ViewportExtent,
        ) -> Result<
            (
                std::collections::BTreeMap<ResourceId, GpuResource>,
                Vec<TextureHandle>,
            ),
            Box<dyn Error>,
        > {
            let hdr = match self.hdr_resource {
                Some(_) => Some(create_render_target(
                    device,
                    extent.width,
                    extent.height,
                    TextureFormat::Rgba16Float,
                )?),
                None => None,
            };
            let scene_color = match self.scene_color_resource {
                Some(_) => Some(create_render_target(
                    device,
                    extent.width,
                    extent.height,
                    self.format,
                )?),
                None => None,
            };
            let fxaa_target = match self.fxaa_resource {
                Some(_) => Some(create_render_target(
                    device,
                    extent.width,
                    extent.height,
                    self.format,
                )?),
                None => None,
            };
            let taa_history = match self.taa_history_resource {
                Some(_) => Some(create_render_target(
                    device,
                    extent.width,
                    extent.height,
                    TextureFormat::Rgba16Float,
                )?),
                None => None,
            };
            let taa_output = match self.taa_output_resource {
                Some(_) => Some(create_render_target(
                    device,
                    extent.width,
                    extent.height,
                    TextureFormat::Rgba16Float,
                )?),
                None => None,
            };
            let cloud_extent = cloud_target_extent(extent);
            let cloud_history = match self.cloud_history_resource {
                Some(_) => Some(create_render_target(
                    device,
                    cloud_extent.width,
                    cloud_extent.height,
                    TextureFormat::Rgba16Float,
                )?),
                None => None,
            };
            let cloud_output = match self.cloud_output_resource {
                Some(_) => Some(create_render_target(
                    device,
                    cloud_extent.width,
                    cloud_extent.height,
                    TextureFormat::Rgba16Float,
                )?),
                None => None,
            };
            let mut wire = || -> Result<(), Box<dyn Error>> {
                // Temporal AA routes bloom and tonemap through the graph
                // resource map, so the direct HDR target binding is only used
                // when TAA is off.
                if !self.taa
                    && let Some(texture) = hdr
                {
                    recorder.set_tonemap_source(device, Some(texture))?;
                    if self.bloom {
                        recorder.set_bloom_source(device, Some(texture))?;
                    }
                }
                // With TAA the tonemap reads the graph's TAA output resource;
                // point its cached view at the freshly created output before
                // the previous texture is destroyed.
                if self.taa
                    && let Some(texture) = taa_output
                {
                    recorder.set_tonemap_source(device, Some(texture))?;
                }
                if self.fxaa {
                    if let Some(texture) = scene_color {
                        recorder.set_fxaa_source(device, Some(texture))?;
                    }
                    if self.present_blit
                        && let Some(texture) = fxaa_target
                    {
                        recorder.set_present_blit_target(device, Some(texture))?;
                    }
                } else if let Some(texture) = scene_color {
                    recorder.set_present_blit_target(device, Some(texture))?;
                }
                Ok(())
            };
            if let Err(error) = wire() {
                for texture in [
                    hdr,
                    scene_color,
                    fxaa_target,
                    taa_history,
                    taa_output,
                    cloud_history,
                    cloud_output,
                ]
                .into_iter()
                .flatten()
                {
                    let _ = device.destroy_texture(texture);
                }
                return Err(error);
            }

            let mut bindings = std::collections::BTreeMap::new();
            if let (Some(resource), Some(texture)) = (self.hdr_resource, hdr) {
                bindings.insert(resource, GpuResource::Texture(texture));
            }
            if let (Some(resource), Some(texture)) = (self.scene_color_resource, scene_color) {
                bindings.insert(resource, GpuResource::Texture(texture));
            }
            if let (Some(resource), Some(texture)) = (self.fxaa_resource, fxaa_target) {
                bindings.insert(resource, GpuResource::Texture(texture));
            }
            if let (Some(resource), Some(texture)) = (self.taa_history_resource, taa_history) {
                bindings.insert(resource, GpuResource::Texture(texture));
            }
            if let (Some(resource), Some(texture)) = (self.taa_output_resource, taa_output) {
                bindings.insert(resource, GpuResource::Texture(texture));
            }
            if let (Some(resource), Some(texture)) = (self.cloud_history_resource, cloud_history) {
                bindings.insert(resource, GpuResource::Texture(texture));
            }
            if let (Some(resource), Some(texture)) = (self.cloud_output_resource, cloud_output) {
                bindings.insert(resource, GpuResource::Texture(texture));
            }
            self.taa_swapped = false;
            self.cloud_swapped = false;
            let mut replaced = Vec::new();
            for (slot, texture) in [
                (&mut self.hdr, hdr),
                (&mut self.scene_color, scene_color),
                (&mut self.fxaa_target, fxaa_target),
                (&mut self.taa_history, taa_history),
                (&mut self.taa_output, taa_output),
                (&mut self.cloud_history, cloud_history),
                (&mut self.cloud_output, cloud_output),
            ] {
                if let Some(texture) = texture
                    && let Some(previous) = slot.replace(texture)
                {
                    replaced.push(previous);
                }
            }
            Ok((bindings, replaced))
        }

        /// Flip the persistent TAA history/output texture pair for the next
        /// submitted frame. Called after a frame is presented so the output
        /// rendered this frame becomes the history input of the next frame.
        fn rotate_taa(&mut self, frame_loop: &mut RenderFrameLoop) -> Result<(), Box<dyn Error>> {
            if let (
                Some(history_resource),
                Some(output_resource),
                Some(history_texture),
                Some(output_texture),
            ) = (
                self.taa_history_resource,
                self.taa_output_resource,
                self.taa_history,
                self.taa_output,
            ) {
                self.taa_swapped = !self.taa_swapped;
                let (history, output) = if self.taa_swapped {
                    (output_texture, history_texture)
                } else {
                    (history_texture, output_texture)
                };
                let external = frame_loop.base_external_mut();
                external.insert(history_resource, GpuResource::Texture(history));
                external.insert(output_resource, GpuResource::Texture(output));
            }
            if let (
                Some(history_resource),
                Some(output_resource),
                Some(history_texture),
                Some(output_texture),
            ) = (
                self.cloud_history_resource,
                self.cloud_output_resource,
                self.cloud_history,
                self.cloud_output,
            ) {
                self.cloud_swapped = !self.cloud_swapped;
                let (history, output) = if self.cloud_swapped {
                    (output_texture, history_texture)
                } else {
                    (history_texture, output_texture)
                };
                let external = frame_loop.base_external_mut();
                external.insert(history_resource, GpuResource::Texture(history));
                external.insert(output_resource, GpuResource::Texture(output));
            }
            Ok(())
        }

        /// Rebuild the targets for `scale` times the swapchain extent, install
        /// them, resolve the new plan and only then destroy the old textures.
        fn refresh(
            &mut self,
            device: &Device,
            frame_loop: &mut RenderFrameLoop,
            graph: &RenderGraph,
            recorder: &mut ForwardSceneRenderer,
            base_extent: ViewportExtent,
            scale: f32,
        ) -> Result<ViewportExtent, Box<dyn Error>> {
            let extent = scaled_viewport(base_extent.width, base_extent.height, scale);
            // Replaced views and textures can still be referenced by in-flight
            // command lists, so finish them before touching the bindings.
            frame_loop.finish_pending_frames(device)?;
            recorder.release_target_sources(device)?;
            let (bindings, replaced) = self.create(device, recorder, extent)?;
            for (resource, gpu_resource) in bindings {
                frame_loop
                    .base_external_mut()
                    .insert(resource, gpu_resource);
            }
            let resolution = graph.resolve_with_caps(extent, &device.caps())?;
            frame_loop.set_resolution(device, graph, &resolution)?;
            // A resolution change retires the previous graph cache, whose
            // texture views still pin the old external targets. Drain them
            // before releasing those targets.
            frame_loop.finish_pending_frames(device)?;
            for texture in replaced {
                device.destroy_texture(texture)?;
            }
            Ok(extent)
        }

        fn destroy(self, device: &Device) -> Result<(), Box<dyn Error>> {
            let mut first_error: Option<Box<dyn Error>> = None;
            for texture in [
                self.hdr,
                self.scene_color,
                self.fxaa_target,
                self.taa_history,
                self.taa_output,
                self.cloud_history,
                self.cloud_output,
            ]
            .into_iter()
            .flatten()
            {
                if let Err(error) = device.destroy_texture(texture)
                    && first_error.is_none()
                {
                    first_error = Some(Box::new(error));
                }
            }
            match first_error {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
    }

    /// Rebuild the external targets for the current swapchain extent and
    /// `scale`, then resize the scene camera and the vertex viewport to match.
    #[allow(clippy::too_many_arguments)]
    fn rebuild_targets(
        device: &Device,
        frame_loop: &mut RenderFrameLoop,
        graph: &RenderGraph,
        recorder: &mut ForwardSceneRenderer,
        scene: &mut PreviewScene,
        targets: &mut RenderTargets,
        info: resonate_rhi::SwapchainInfo,
        scale: f32,
    ) -> Result<ViewportExtent, Box<dyn Error>> {
        let base = ViewportExtent {
            width: info.width,
            height: info.height,
        };
        let extent = if targets.has_external_targets() {
            targets.refresh(device, frame_loop, graph, recorder, base, scale)?
        } else {
            let resolution = graph.resolve_with_caps(base, &device.caps())?;
            frame_loop.set_resolution(device, graph, &resolution)?;
            base
        };
        if targets.taa {
            recorder.request_history_reset();
        }
        if targets.has_cloud_history() {
            recorder.request_cloud_history_reset();
        }
        scene.resize(extent.width, extent.height)?;
        recorder.set_scene_viewport(extent);
        Ok(extent)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_event_loop(
        platform: &dyn PlatformBackend,
        device: &Device,
        frame_loop: &mut RenderFrameLoop,
        graphics_queue: QueueHandle,
        graph: &RenderGraph,
        recorder: &mut ForwardSceneRenderer,
        scene: &mut PreviewScene,
        data_recorder: &mut NoopDataRecorder,
        shadow_map_resource: Option<ResourceId>,
        targets: &mut RenderTargets,
        render_scale: f32,
        dynamic_resolution: bool,
        target_fps: f32,
        max_frames: Option<u64>,
        preview_atmosphere: &mut Option<PreviewAtmosphere>,
        sky_environment: &mut Option<SkyEnvironmentCapture>,
        preview_sun: PreviewSun,
    ) -> Result<(), Box<dyn Error>> {
        let mut waiter = PlatformFrameWait::new(platform);
        let mut scale = render_scale;
        let info = frame_loop.presenter().info();
        let mut extent = scaled_viewport(info.width, info.height, scale);
        let mut presented = 0u64;
        let mut report_start = Instant::now();
        let mut report_frames = 0u64;
        let mut report_stalls = 0u64;
        let mut sum_drain = Duration::ZERO;
        let mut sum_plan = Duration::ZERO;
        let mut sum_wait = Duration::ZERO;
        let mut sum_prepare = Duration::ZERO;
        let mut sum_acquire = Duration::ZERO;
        let mut sum_execute = Duration::ZERO;
        let mut sum_present = Duration::ZERO;
        let mut sum_total = Duration::ZERO;
        let mut sum_late = Duration::ZERO;
        let mut sum_scene_update = Duration::ZERO;
        let mut sum_host = Duration::ZERO;
        let mut sum_missed = 0u64;
        // Per-pass GPU samples accumulate once per published timing generation
        // so a delayed sample is never counted twice.
        let mut pass_totals: BTreeMap<String, (Duration, u64)> = BTreeMap::new();
        let mut pass_order: Vec<String> = Vec::new();
        let mut pass_frame_total = Duration::ZERO;
        let mut pass_sample_frames = 0u64;
        let mut last_pass_generation = 0u64;
        let mut pass_timing_unavailable_reported = false;
        let mut last_capacity_stats = None;
        // Frame-start timestamps give the wall-clock interval used as the
        // GPU-time proxy when timestamp queries are unavailable.
        let mut last_frame_now: Option<Duration> = None;
        let mut last_resolution_note = String::from("-");
        let mut last_gpu_ratio = 0.0f32;
        let mut last_cpu_ratio = 0.0f32;
        loop {
            let mut quit = false;
            let mut resized = None;
            for event in platform.pump_events(0) {
                match event.kind {
                    PlatformEventKind::QuitRequested => quit = true,
                    PlatformEventKind::SurfaceResized { width, height, .. }
                        if width > 0 && height > 0 =>
                    {
                        resized = Some((width, height));
                    }
                    _ => {}
                }
            }
            if quit {
                break;
            }
            if let Some((width, height)) = resized {
                let current = frame_loop.presenter().info();
                if width != current.width || height != current.height {
                    let info = frame_loop.resize(device, width, height, recorder)?;
                    extent = rebuild_targets(
                        device, frame_loop, graph, recorder, scene, targets, info, scale,
                    )?;
                    println!(
                        "resized: {}x{} (format {:?}, render {}x{}, scale {:.2})",
                        info.width, info.height, info.format, extent.width, extent.height, scale
                    );
                }
            }
            if let Some(limit) = max_frames
                && presented >= limit
            {
                break;
            }
            let host_start = Instant::now();
            let sun_direction = preview_sun.direction_at(scene.elapsed_seconds());
            scene.set_sun_direction(sun_direction)?;
            if let Some(atmosphere) = preview_atmosphere.as_mut() {
                let sun_array = [sun_direction.x, sun_direction.y, sun_direction.z];
                let decision =
                    atmosphere
                        .cache
                        .request(&atmosphere.params, sun_array, Instant::now());
                if let SkyViewDecision::Baked(index) = decision {
                    let baked = atmosphere.cache.entry(index).map(|entry| {
                        (
                            entry.texture.clone(),
                            entry.irradiance,
                            entry.elevation_degrees,
                        )
                    });
                    if let Some((texture, irradiance, elevation)) = baked {
                        let rebake_started = Instant::now();
                        // Replacing the sky-view texture releases the previous
                        // one and rewrites descriptor sets, so recorded frames
                        // that reference them must retire first.
                        frame_loop.finish_pending_frames(device)?;
                        recorder.update_atmosphere_sky_view(device, graphics_queue, &texture)?;
                        if let Some(capture) = sky_environment.as_mut() {
                            capture.update_atmosphere_sky_view(device, graphics_queue, &texture)?;
                            let view = environment_capture_view(
                                extent.width,
                                extent.height,
                                sun_direction,
                            )?;
                            capture.capture(device, graphics_queue, &view)?;
                        }
                        let transmittance = sun_transmittance(&atmosphere.params, 0.0, sun_array);
                        atmosphere.sun_transmittance = transmittance;
                        atmosphere.ambient = irradiance;
                        if let Some(base) = atmosphere.cloud_base.as_mut() {
                            base.sun_transmittance = transmittance;
                            base.ambient_color = [
                                irradiance[0] * 6.0,
                                irradiance[1] * 6.0,
                                irradiance[2] * 6.0,
                            ];
                            recorder.set_cloud_parameters(*base);
                        }
                        println!(
                            "atmosphere: sky-view rebaked (sun elevation {:.1} deg, bucket {:.1} deg, upload+capture {:.1}ms, bakes={}, sun transmittance [{:.2}, {:.2}, {:.2}], sky irradiance [{:.3}, {:.3}, {:.3}])",
                            sun_elevation_degrees(sun_array),
                            elevation,
                            rebake_started.elapsed().as_secs_f32() * 1000.0,
                            atmosphere.cache.bake_count(),
                            atmosphere.sun_transmittance[0],
                            atmosphere.sun_transmittance[1],
                            atmosphere.sun_transmittance[2],
                            atmosphere.ambient[0],
                            atmosphere.ambient[1],
                            atmosphere.ambient[2]
                        );
                    }
                }
            }
            let scene_start = Instant::now();
            scene.update(recorder)?;
            let scene_update = scene_start.elapsed();
            if let Some(resource) = shadow_map_resource
                && let Some(texture) = recorder.shadow_map_texture()
            {
                frame_loop
                    .base_external_mut()
                    .insert(resource, GpuResource::Texture(texture));
            }
            // TAA alternates its history/output descriptors each frame. The
            // rendered preview keeps one frame in flight while that pair is
            // rotating so a descriptor update never targets pending work.
            if targets.taa || targets.has_cloud_history() {
                frame_loop.finish_pending_frames(device)?;
            }
            let now = waiter.now();
            let outcome = frame_loop.render_frame_with_wait(
                device,
                RenderQueues::new(graphics_queue),
                graph,
                now,
                &mut waiter,
                data_recorder,
                recorder,
            )?;
            let host_elapsed = host_start.elapsed();
            match outcome {
                FrameOutcome::Presented { frame, result, .. } => {
                    presented += 1;
                    report_frames += 1;
                    targets.rotate_taa(frame_loop)?;
                    sum_scene_update += scene_update;
                    sum_host += host_elapsed;
                    let capacity = recorder.capacity_stats();
                    if capacity.has_drops() && last_capacity_stats != Some(capacity) {
                        last_capacity_stats = Some(capacity);
                        let message = format!(
                            "capacity: instances demanded={} uploaded={} dropped={} | point_lights demanded={} uploaded={} dropped={} | cluster_indices demanded={} uploaded={} dropped={} capacity={} clusters={} measured={}",
                            capacity.scene_instances_demanded,
                            capacity.scene_instances_uploaded,
                            capacity.scene_instances_dropped,
                            capacity.point_lights_demanded,
                            capacity.point_lights_uploaded,
                            capacity.point_lights_dropped,
                            capacity.cluster_light_indices_demanded,
                            capacity.cluster_light_indices_uploaded,
                            capacity.cluster_light_indices_dropped,
                            capacity.cluster_light_indices_capacity,
                            capacity.cluster_count,
                            capacity.cluster_light_demand_measured
                        );
                        println!("{message}");
                        #[cfg(target_os = "android")]
                        resonate_platform::android_log(
                            resonate_platform::ANDROID_LOG_WARN,
                            "ResonateSmoke",
                            &message,
                        );
                    }
                    if let Some(timings) = frame_loop.last_frame_timings() {
                        sum_drain += timings.drain;
                        sum_plan += timings.plan;
                        sum_wait += timings.wait;
                        sum_prepare += timings.prepare_data;
                        sum_acquire += timings.acquire;
                        sum_execute += timings.execute;
                        sum_present += timings.present;
                        sum_total += timings.total;
                        sum_late += timings.late_by;
                        sum_missed += u64::from(timings.missed_periods);
                        let frame_interval =
                            last_frame_now.map(|previous| now.saturating_sub(previous));
                        last_frame_now = Some(now);
                        // Interval feedback must exclude the pacer's own sleep;
                        // otherwise a frame-rate cap makes every frame look exactly
                        // as expensive as the target and prevents upscaling.
                        let busy_interval =
                            frame_interval.map(|interval| interval.saturating_sub(timings.wait));
                        // CPU busy excludes the pacing wait and the driver
                        // acquire/present calls; feeding the full frame time
                        // here made a frame-rate cap look CPU bound.
                        let cpu_busy =
                            timings.drain + timings.prepare_data + timings.plan + timings.execute;
                        if dynamic_resolution
                            && let Some(decision) = frame_loop.observe_frame_feedback(
                                device,
                                cpu_busy,
                                busy_interval,
                            )?
                        {
                            last_resolution_note = format!("{:?}", decision.reason);
                            last_gpu_ratio = decision.gpu_ratio;
                            last_cpu_ratio = decision.cpu_ratio;
                            if decision.changed() {
                                scale = decision.scale;
                                let info = frame_loop.presenter().info();
                                extent = rebuild_targets(
                                    device, frame_loop, graph, recorder, scene, targets, info,
                                    scale,
                                )?;
                                // Rebuilding targets waits for in-flight frames
                                // and must not be attributed to the next frame's
                                // interval feedback or it would immediately
                                // trigger a compensating downscale.
                                last_frame_now = None;
                                println!(
                                    "dynamic resolution: scale {:.2} -> {:.2} ({:?}, gpu {:.2}x cpu {:.2}x target, render {}x{})",
                                    decision.previous_scale,
                                    decision.scale,
                                    decision.reason,
                                    decision.gpu_ratio,
                                    decision.cpu_ratio,
                                    extent.width,
                                    extent.height
                                );
                            }
                        }
                    }
                    let generation = frame_loop.gpu_timing_generation();
                    if generation != last_pass_generation {
                        last_pass_generation = generation;
                        if let Some(passes) = frame_loop.last_pass_timings() {
                            let mut frame_total = Duration::ZERO;
                            for pass in passes {
                                if !pass_totals.contains_key(&pass.name) {
                                    pass_order.push(pass.name.clone());
                                }
                                let entry = pass_totals
                                    .entry(pass.name.clone())
                                    .or_insert((Duration::ZERO, 0));
                                entry.0 += pass.duration;
                                entry.1 += 1;
                                frame_total += pass.duration;
                            }
                            pass_frame_total += frame_total;
                            pass_sample_frames += 1;
                        }
                    }
                    if result != PresentResult::Presented || frame_loop.presenter().needs_recreate()
                    {
                        let info = frame_loop.recreate(device, recorder)?;
                        extent = rebuild_targets(
                            device, frame_loop, graph, recorder, scene, targets, info, scale,
                        )?;
                        println!(
                            "recreated after present {:?}: {}x{} (render {}x{}, scale {:.2})",
                            result, info.width, info.height, extent.width, extent.height, scale
                        );
                    }
                    if report_start.elapsed() >= Duration::from_secs(1) {
                        let info = frame_loop.presenter().info();
                        let elapsed = report_start.elapsed().as_secs_f32();
                        let frames = report_frames.max(1) as f64;
                        let avg_ms = |duration: Duration| duration.as_secs_f64() * 1000.0 / frames;
                        let message = format!(
                            "frame={} fps={:.1} image={} size={}x{} format={:?} drain={:.2}ms plan={:.2}ms wait={:.2}ms prep={:.2}ms acq={:.2}ms exec={:.2}ms present={:.2}ms total={:.2}ms late={:.2}ms scene={:.2}ms host={:.2}ms missed={} stalls={} scale={:.2} reason={} gpu={:.2}x cpu={:.2}x render={}x{}",
                            presented,
                            report_frames as f32 / elapsed,
                            frame.image_index,
                            info.width,
                            info.height,
                            info.format,
                            avg_ms(sum_drain),
                            avg_ms(sum_plan),
                            avg_ms(sum_wait),
                            avg_ms(sum_prepare),
                            avg_ms(sum_acquire),
                            avg_ms(sum_execute),
                            avg_ms(sum_present),
                            avg_ms(sum_total),
                            avg_ms(sum_late),
                            avg_ms(sum_scene_update),
                            avg_ms(sum_host),
                            sum_missed,
                            report_stalls,
                            scale,
                            last_resolution_note,
                            last_gpu_ratio,
                            last_cpu_ratio,
                            extent.width,
                            extent.height
                        );
                        println!("{message}");
                        #[cfg(target_os = "android")]
                        resonate_platform::android_log(
                            resonate_platform::ANDROID_LOG_INFO,
                            "ResonateSmoke",
                            &message,
                        );
                        let submission = recorder.submission_stats();
                        let submission_message = format!(
                            "submission: scene_draw_calls={} scene_batches={} forward_draw_calls={} depth_prepass_draw_calls={} shadow_draw_calls={} shadow_batches={} point_shadow_draw_calls={} point_shadow_batches={} motion_vector_draw_calls={} taa_draw_calls={} material_binds={} instances_uploaded={} capacity={} shadow_casters={} cascade_casters={:?} cascade_culled={:?}",
                            submission.scene_draw_calls,
                            submission.scene_batches,
                            submission.forward_draw_calls,
                            submission.depth_prepass_draw_calls,
                            submission.shadow_draw_calls,
                            submission.shadow_batches,
                            submission.point_shadow_draw_calls,
                            submission.point_shadow_batches,
                            submission.motion_vector_draw_calls,
                            submission.taa_draw_calls,
                            submission.material_binds,
                            submission.instances_uploaded,
                            submission.scene_instance_capacity,
                            submission.shadow_casters,
                            submission.cascade_casters,
                            submission.cascade_culled
                        );
                        println!("{submission_message}");
                        #[cfg(target_os = "android")]
                        resonate_platform::android_log(
                            resonate_platform::ANDROID_LOG_INFO,
                            "ResonateSmoke",
                            &submission_message,
                        );
                        if pass_totals.is_empty() {
                            if !pass_timing_unavailable_reported {
                                if frame_loop.is_gpu_timing_enabled() {
                                    log_startup(
                                        "gpu passes: no timestamp samples published; per-pass GPU timing unavailable",
                                    );
                                } else {
                                    log_startup(
                                        "gpu passes: unavailable (GPU timestamp queries disabled at startup)",
                                    );
                                }
                                pass_timing_unavailable_reported = true;
                            }
                        } else {
                            let budget = 1000.0 / f64::from(target_fps.max(1.0));
                            let mut fields = String::new();
                            for name in &pass_order {
                                if let Some((sum, count)) = pass_totals.get(name)
                                    && *count > 0
                                {
                                    fields.push_str(&format!(
                                        " {name}={:.2}ms",
                                        sum.as_secs_f64() * 1000.0 / *count as f64
                                    ));
                                }
                            }
                            let samples = pass_sample_frames.max(1) as f64;
                            let total = pass_frame_total.as_secs_f64() * 1000.0 / samples;
                            let message = format!(
                                "gpu passes:{fields} total={total:.2}ms budget={budget:.2}ms ({:.0}%) samples={}",
                                total / budget * 100.0,
                                pass_sample_frames,
                            );
                            println!("{message}");
                            #[cfg(target_os = "android")]
                            resonate_platform::android_log(
                                resonate_platform::ANDROID_LOG_INFO,
                                "ResonateSmoke",
                                &message,
                            );
                            pass_totals.clear();
                            pass_order.clear();
                            pass_frame_total = Duration::ZERO;
                            pass_sample_frames = 0;
                        }
                        report_start = Instant::now();
                        report_frames = 0;
                        report_stalls = 0;
                        sum_drain = Duration::ZERO;
                        sum_plan = Duration::ZERO;
                        sum_wait = Duration::ZERO;
                        sum_prepare = Duration::ZERO;
                        sum_acquire = Duration::ZERO;
                        sum_execute = Duration::ZERO;
                        sum_present = Duration::ZERO;
                        sum_total = Duration::ZERO;
                        sum_late = Duration::ZERO;
                        sum_scene_update = Duration::ZERO;
                        sum_host = Duration::ZERO;
                        sum_missed = 0;
                    }
                }
                FrameOutcome::WaitForPresent { .. } => {
                    report_stalls += 1;
                    platform.wait_events(Duration::from_millis(1));
                }
                FrameOutcome::OutOfDate => {
                    let info = frame_loop.recreate(device, recorder)?;
                    extent = rebuild_targets(
                        device, frame_loop, graph, recorder, scene, targets, info, scale,
                    )?;
                    println!(
                        "recreated out-of-date swapchain: {}x{} (render {}x{}, scale {:.2})",
                        info.width, info.height, extent.width, extent.height, scale
                    );
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AntialiasMode, BloomMode, CloudMode, ColorPipelineRequest, IblMode, PointShadowMode,
        PreviewOptions, ShadowCascadesOption, SkyMode, SsaoMode,
    };

    fn parse(args: &[&str]) -> Result<PreviewOptions, String> {
        let args: Vec<String> = args.iter().map(|value| value.to_string()).collect();
        PreviewOptions::parse(&args)
    }

    #[test]
    fn preview_options_default_to_auto_color_path_and_antialiasing() {
        let options = parse(&["--window"]).unwrap();
        assert_eq!(options.color_pipeline, ColorPipelineRequest::Auto);
        assert_eq!(options.antialias, AntialiasMode::Auto);
        assert_eq!(options.sky, SkyMode::Auto);
        assert_eq!(options.ibl, IblMode::Auto);
        assert_eq!(options.clouds, CloudMode::Auto);
        assert_eq!(options.ssao, SsaoMode::Auto);
        assert_eq!(options.render_scale, 1.0);
    }

    #[test]
    fn preview_options_parse_ssao_modes() {
        assert_eq!(parse(&["--ssao", "auto"]).unwrap().ssao, SsaoMode::Auto);
        assert_eq!(parse(&["--ssao", "on"]).unwrap().ssao, SsaoMode::On);
        assert_eq!(parse(&["--ssao", "off"]).unwrap().ssao, SsaoMode::Off);
        assert!(parse(&["--ssao", "basic"]).is_err());
        assert!(parse(&["--ssao"]).is_err());
    }

    #[test]
    fn preview_options_parse_bloom_modes() {
        assert_eq!(parse(&["--bloom", "auto"]).unwrap().bloom, BloomMode::Auto);
        assert_eq!(parse(&["--bloom", "on"]).unwrap().bloom, BloomMode::On);
        assert_eq!(parse(&["--bloom", "off"]).unwrap().bloom, BloomMode::Off);
        assert!(parse(&["--bloom", "high"]).is_err());
        assert!(parse(&["--bloom"]).is_err());
    }

    #[test]
    fn parses_point_shadow_mode() {
        assert_eq!(
            parse(&["--point-shadows", "auto"]).unwrap().point_shadows,
            PointShadowMode::Auto
        );
        assert_eq!(
            parse(&["--point-shadows", "on"]).unwrap().point_shadows,
            PointShadowMode::On
        );
        assert_eq!(
            parse(&["--point-shadows", "off"]).unwrap().point_shadows,
            PointShadowMode::Off
        );
        assert!(parse(&["--point-shadows", "low"]).is_err());
        assert!(parse(&["--point-shadows"]).is_err());
    }

    #[test]
    fn preview_options_parse_cloud_modes() {
        assert_eq!(
            parse(&["--clouds", "auto"]).unwrap().clouds,
            CloudMode::Auto
        );
        assert_eq!(parse(&["--clouds", "on"]).unwrap().clouds, CloudMode::On);
        assert_eq!(parse(&["--clouds", "off"]).unwrap().clouds, CloudMode::Off);
        assert_eq!(
            parse(&["--clouds", "layered"]).unwrap().clouds,
            CloudMode::Layered
        );
        assert_eq!(
            parse(&["--clouds", "volumetric"]).unwrap().clouds,
            CloudMode::Volumetric
        );
        assert!(parse(&["--clouds", "basic"]).is_err());
        assert!(parse(&["--clouds"]).is_err());
    }

    #[test]
    fn preview_options_parse_ibl_modes() {
        assert_eq!(parse(&["--ibl", "auto"]).unwrap().ibl, IblMode::Auto);
        assert_eq!(parse(&["--ibl", "off"]).unwrap().ibl, IblMode::Off);
        assert!(parse(&["--ibl", "on"]).is_err());
        assert!(parse(&["--ibl"]).is_err());
    }

    #[test]
    fn preview_options_parse_sky_modes() {
        assert_eq!(parse(&["--sky", "auto"]).unwrap().sky, SkyMode::Auto);
        assert_eq!(parse(&["--sky", "basic"]).unwrap().sky, SkyMode::Basic);
        assert_eq!(parse(&["--sky", "off"]).unwrap().sky, SkyMode::Off);
        assert!(parse(&["--sky", "clouds"]).is_err());
        assert!(parse(&["--sky"]).is_err());
    }

    #[test]
    fn preview_options_parse_sun_controls() {
        let options = parse(&["--window"]).unwrap();
        assert_f32_eq(options.sun_elevation, super::DEFAULT_SUN_ELEVATION_DEGREES);
        assert_f32_eq(options.sun_azimuth, super::DEFAULT_SUN_AZIMUTH_DEGREES);
        assert_eq!(options.sun_cycle, None);

        let custom = parse(&[
            "--sun-elevation",
            "10.5",
            "--sun-azimuth",
            "-120",
            "--sun-cycle",
            "30",
        ])
        .unwrap();
        assert_f32_eq(custom.sun_elevation, 10.5);
        assert_f32_eq(custom.sun_azimuth, -120.0);
        assert_eq!(custom.sun_cycle, Some(30.0));

        assert!(parse(&["--sun-elevation", "91"]).is_err());
        assert!(parse(&["--sun-elevation", "-91"]).is_err());
        assert!(parse(&["--sun-elevation"]).is_err());
        assert!(parse(&["--sun-azimuth", "400"]).is_err());
        assert!(parse(&["--sun-azimuth"]).is_err());
        assert!(parse(&["--sun-cycle", "0.5"]).is_err());
        assert!(parse(&["--sun-cycle"]).is_err());
    }

    #[test]
    fn cloud_target_extent_rounds_up_odd_extents() {
        let extent = |width, height| resonate_render::graph::ViewportExtent { width, height };
        let even = super::renderer::cloud_target_extent(extent(640, 360));
        assert_eq!((even.width, even.height), (320, 180));
        let odd = super::renderer::cloud_target_extent(extent(885, 481));
        assert_eq!((odd.width, odd.height), (443, 241));
        let tiny = super::renderer::cloud_target_extent(extent(1, 1));
        assert_eq!((tiny.width, tiny.height), (1, 1));
    }

    #[test]
    fn preview_sun_cycle_animates_direction() {
        let fixed = super::renderer::PreviewSun {
            elevation_degrees: 30.0,
            azimuth_degrees: 60.0,
            cycle_seconds: None,
        };
        let first = fixed.direction_at(0.0);
        let later = fixed.direction_at(12.5);
        assert_f32_eq(first.x, later.x);
        assert_f32_eq(first.y, later.y);
        assert_f32_eq(first.z, later.z);

        let animated = super::renderer::PreviewSun {
            cycle_seconds: Some(40.0),
            ..fixed
        };
        let start = animated.direction_at(0.0);
        let quarter = animated.direction_at(10.0);
        // A quarter period raises the elevation by 15 degrees and turns the
        // azimuth by 90 degrees.
        let close = |actual: f32, expected: f32| {
            assert!(
                (actual - expected).abs() < 1.0e-3,
                "expected {expected}, got {actual}"
            );
        };
        close(start.z.clamp(-1.0, 1.0).asin().to_degrees(), 30.0);
        close(start.y.atan2(start.x).to_degrees(), 60.0);
        close(quarter.z.clamp(-1.0, 1.0).asin().to_degrees(), 45.0);
        close(quarter.y.atan2(quarter.x).to_degrees(), 150.0);
    }

    #[test]
    fn sky_material_parameters_map_to_renderer_parameters() {
        let text = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../assets/engine/materials/sky.rmat"
        ));
        let definition = resonate_render::material::parse_material_str("sky.rmat", text).unwrap();
        let parameters = super::renderer::sky_parameters_from_material(&definition).unwrap();
        assert_eq!(
            parameters,
            resonate_render::pipeline::SkyParameters {
                cloud_enabled: true,
                ..Default::default()
            }
        );

        let custom = r#"<material name="sky" version="1">
  <shader model="sky" module="sky"/>
  <parameters>
    <parameter name="sunAngularRadius" type="scalar" value="0.02"/>
    <parameter name="sunDiskIntensity" type="scalar" value="0.8"/>
    <parameter name="glowIntensity" type="scalar" value="0.45"/>
    <parameter name="glowExponent" type="scalar" value="64"/>
    <parameter name="wideGlowIntensity" type="scalar" value="0.03"/>
    <parameter name="wideGlowExponent" type="scalar" value="4"/>
    <parameter name="starIntensity" type="scalar" value="0.25"/>
    <parameter name="intensity" type="scalar" value="1.5"/>
    <parameter name="zenithMultiplier" type="color" value="1.2 1.3 1.4 1"/>
    <parameter name="horizonMultiplier" type="color" value="0.7 0.8 0.9 1"/>
    <parameter name="groundMultiplier" type="color" value="0.3 0.2 0.1 1"/>
  </parameters>
  <render_state blend="opaque" cull="none" depth_test="false" depth_write="false"/>
</material>"#;
        let definition =
            resonate_render::material::parse_material_str("custom-sky.rmat", custom).unwrap();
        let parameters = super::renderer::sky_parameters_from_material(&definition).unwrap();
        assert_f32_eq(parameters.sun_angular_radius, 0.02);
        assert_f32_eq(parameters.sun_disk_intensity, 0.8);
        assert_f32_eq(parameters.glow_intensity, 0.45);
        assert_f32_eq(parameters.glow_exponent, 64.0);
        assert_f32_eq(parameters.wide_glow_intensity, 0.03);
        assert_f32_eq(parameters.wide_glow_exponent, 4.0);
        assert_f32_eq(parameters.star_intensity, 0.25);
        assert_f32_eq(parameters.intensity, 1.5);
        assert_eq!(parameters.zenith_multiplier, [1.2, 1.3, 1.4]);
        assert_eq!(parameters.horizon_multiplier, [0.7, 0.8, 0.9]);
        assert_eq!(parameters.ground_multiplier, [0.3, 0.2, 0.1]);
    }

    fn assert_f32_eq(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1.0e-6,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn preview_options_parse_color_pipeline_overrides() {
        assert_eq!(
            parse(&["--color-pipeline", "hdr"]).unwrap().color_pipeline,
            ColorPipelineRequest::Hdr
        );
        assert_eq!(
            parse(&["--color-pipeline", "ldr"]).unwrap().color_pipeline,
            ColorPipelineRequest::Ldr
        );
        assert_eq!(
            parse(&["--color-pipeline", "ldr-direct"])
                .unwrap()
                .color_pipeline,
            ColorPipelineRequest::LdrDirect
        );
        assert_eq!(
            parse(&["--aa", "none"]).unwrap().antialias,
            AntialiasMode::None
        );
        assert_eq!(
            parse(&["--aa", "off"]).unwrap().antialias,
            AntialiasMode::None
        );
        assert_eq!(
            parse(&["--aa", "fxaa"]).unwrap().antialias,
            AntialiasMode::Fxaa
        );
        assert_eq!(
            parse(&["--aa", "taa"]).unwrap().antialias,
            AntialiasMode::Taa
        );
    }

    #[test]
    fn preview_options_reject_unknown_color_pipeline_and_antialias() {
        assert!(parse(&["--color-pipeline", "aces"]).is_err());
        assert!(parse(&["--color-pipeline"]).is_err());
        assert!(parse(&["--aa", "msaa"]).is_err());
        assert!(parse(&["--aa"]).is_err());
    }

    #[test]
    fn preview_options_parse_shadow_cascade_overrides() {
        let options = parse(&["--window"]).unwrap();
        assert_eq!(options.shadow_cascades, ShadowCascadesOption::Default);
        assert_eq!(options.shadow_map_size, None);
        assert_eq!(
            parse(&["--shadow-cascades", "2"]).unwrap().shadow_cascades,
            ShadowCascadesOption::Count(2)
        );
        assert_eq!(
            parse(&["--shadow-cascades", "4"]).unwrap().shadow_cascades,
            ShadowCascadesOption::Count(4)
        );
        assert_eq!(
            parse(&["--shadow-cascades", "off"])
                .unwrap()
                .shadow_cascades,
            ShadowCascadesOption::Off
        );
        assert_eq!(
            parse(&["--shadow-cascades", "0"]).unwrap().shadow_cascades,
            ShadowCascadesOption::Off
        );
        assert_eq!(
            parse(&["--shadow-map-size", "2048"])
                .unwrap()
                .shadow_map_size,
            Some(2048)
        );
        assert!(parse(&["--shadow-cascades", "5"]).is_err());
        assert!(parse(&["--shadow-cascades"]).is_err());
        assert!(parse(&["--shadow-map-size", "512"]).is_err());
    }
}
