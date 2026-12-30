use std::collections::BTreeMap;

use resonate_math::{Mat4, Vec3, look_at_rh_zup, perspective_rh_reverse_z};
use resonate_render::execution::{GpuResource, RenderExecutor, RenderQueues};
use resonate_render::extract::{
    RenderExtractStats, RenderFramePacket, RenderItem, RenderLight, RenderView,
};
use resonate_render::graph::{ExecutionPlan, ResolutionPlan, ViewportExtent};
use resonate_render::material::{
    MaterialInstance, MaterialShaderPair, MaterialValue, parse_material_str,
};
use resonate_render::mesh::{RawMesh, RawVertex};
use resonate_render::pipeline::{
    ForwardPath, ForwardPipeline, ForwardPipelineConfig, ForwardSceneRenderer,
    SkyEnvironmentCapture, SkyEnvironmentDesc, SkyParameters,
};
use resonate_render::shader::{
    CookedShader, ShaderCompileError, ShaderStageKind, SlangCompileRequest, SlangCompiler,
};
use resonate_render::texture::{GpuTextureCache, RawTexture, RawTextureFormat};
use resonate_rhi::{
    AccessFlags, Barrier, BarrierFlags, BufferDesc, BufferState, BufferTextureCopy, BufferUsage,
    CommandPoolDesc, Device, DeviceDesc, Instance, MemoryKind, PipelineStage, QueueHandle,
    QueueKind, RhiError, SubresourceRange, TextureBarrier, TextureDesc, TextureDimension,
    TextureExtent, TextureFormat, TextureHandle, TextureLayout, TextureOrigin, TextureState,
    TextureSubresourceRegion, TextureUsage,
};

const SCENE_SHADER_SOURCE: &str = include_str!("../../../../assets/engine/shaders/forward.slang");

// Stable asset IDs of the preview sample textures referenced by `forward.rmat`.
const PREVIEW_NORMAL_TEXTURE_ASSET_ID: u64 = 17_841_971_041_345_136_520;
const PREVIEW_ORM_TEXTURE_ASSET_ID: u64 = 12_669_041_823_268_889_949;
const PREVIEW_EMISSIVE_TEXTURE_ASSET_ID: u64 = 12_853_477_374_806_688_490;

fn solid_texture(pixel: [u8; 4]) -> RawTexture {
    RawTexture::new(1, 1, RawTextureFormat::Rgba8Unorm, pixel.to_vec()).unwrap()
}
const SKY_SHADER_SOURCE: &str = include_str!("../../../../assets/engine/shaders/sky.slang");
const SKY_PREFILTER_SHADER_SOURCE: &str =
    include_str!("../../../../assets/engine/shaders/sky_prefilter.slang");
const SHADOW_SHADER_SOURCE: &str = include_str!("../../../../assets/engine/shaders/shadow.slang");
const MATERIAL_XML: &str = include_str!("../../../../assets/engine/materials/forward.rmat");

/// A metal and a dielectric must not share the same response: the dielectric
/// keeps a broad diffuse term while the metal drops diffuse and returns a
/// base-color-tinted environment reflection instead of black or white.
#[test]
fn pbr_metallic_and_dielectric_respond_differently() {
    let Some(mut harness) = PbrHarness::new() else {
        return;
    };
    let mut metal = harness.material();
    metal
        .set_override("metallic", MaterialValue::Scalar(1.0))
        .unwrap();
    harness.set_right_material(metal);
    let pixels = harness.render();

    let dielectric = pixels.pixel(31, 32);
    let metallic = pixels.pixel(32, 32);
    assert!(
        dielectric[0] > 40,
        "dielectric should keep a bright diffuse response: {dielectric:?}"
    );
    assert!(
        metallic[0] > 4,
        "metal must receive environment specular instead of rendering black: {metallic:?}"
    );
    assert!(
        metallic[0] > dielectric[0] + 40,
        "metal should replace diffuse with a base-color-tinted specular lobe: dielectric={dielectric:?} metal={metallic:?}"
    );
    assert!(
        metallic[0] < 250,
        "metal must not blow out to a mirror-white surface without a probe: {metallic:?}"
    );
    harness.finish();
}

/// Low roughness concentrates the GGX lobe into a bright highlight while high
/// roughness spreads and dims it at the same view/light configuration.
#[test]
fn pbr_roughness_concentrates_specular_highlight() {
    let Some(mut harness) = PbrHarness::new() else {
        return;
    };
    let mut glossy = harness.material();
    glossy
        .set_override("roughness", MaterialValue::Scalar(0.2))
        .unwrap();
    harness.set_right_material(glossy);
    let pixels = harness.render();

    let rough = pixels.pixel(31, 32);
    let glossy = pixels.pixel(32, 32);
    assert!(
        glossy[0] > 200,
        "low roughness should produce a concentrated bright highlight: glossy={glossy:?} rough={rough:?}"
    );
    assert!(
        rough[0] < 150,
        "high roughness should spread and dim the highlight: rough={rough:?} glossy={glossy:?}"
    );
    harness.finish();
}

/// Scene color must stay finite and non-negative after the PBR evaluation so
/// the HDR chain never receives NaN/Inf.
#[test]
fn pbr_scene_color_has_no_nan_or_negative_values() {
    let Some(mut harness) = PbrHarness::new() else {
        return;
    };
    let mut mirror = harness.material();
    mirror
        .set_override("metallic", MaterialValue::Scalar(1.0))
        .unwrap();
    mirror
        .set_override("roughness", MaterialValue::Scalar(0.02))
        .unwrap();
    harness.set_right_material(mirror);
    let pixels = harness.render();
    for y in (0..64).step_by(15) {
        for x in (0..64).step_by(15) {
            let pixel = pixels.pixel(x, y);
            assert_eq!(pixel[3], 255, "scene color must be opaque at ({x}, {y})");
            for channel in &pixel[..3] {
                assert!(
                    *channel < 255,
                    "no channel may clamp to white at ({x}, {y}): {pixel:?}"
                );
            }
        }
    }
    harness.finish();
}

/// Captured sky environment must feed the metal environment term: the surface
/// colour changes compared to the analytic fallback, stays non-black, and does
/// not explode, all without validation errors during capture or rendering.
#[test]
fn pbr_captured_environment_feeds_metal_reflection() {
    let Some(mut harness) = PbrHarness::new() else {
        return;
    };
    let mut metal = harness.material();
    metal
        .set_override("metallic", MaterialValue::Scalar(1.0))
        .unwrap();
    metal
        .set_override("roughness", MaterialValue::Scalar(0.6))
        .unwrap();
    harness.set_right_material(metal);
    let analytic = harness.render();

    let environment = harness
        .capture_environment()
        .expect("captured sky environment must be available");
    harness
        .renderer
        .set_sky_environment(&harness.device, environment.texture)
        .unwrap();
    // The renderer caches its prepared frame slots per frame number, so the
    // follow-up frame must advance the packet before capturing the new state.
    let mut packet = scene_packet();
    packet.frame_number = 2;
    harness.renderer.set_frame_packet(packet);
    let ibl = harness.render();

    assert_ne!(
        analytic.pixel(32, 32),
        ibl.pixel(32, 32),
        "the captured environment must change the shaded result"
    );

    let lit = ibl.pixel(32, 32);
    assert!(
        lit[0] > 4,
        "metal must not go black with a captured environment: {lit:?}"
    );
    assert!(
        lit[0] < 250,
        "captured environment must not blow the metal out: {lit:?}"
    );
    let mut differs = false;
    for y in (0..64).step_by(7) {
        for x in (0..64).step_by(7) {
            let before = analytic.pixel(x, y);
            let after = ibl.pixel(x, y);
            assert_eq!(after[3], 255, "scene color must stay opaque at ({x}, {y})");
            if before[..3]
                .iter()
                .zip(after[..3].iter())
                .any(|(a, b)| a.abs_diff(*b) >= 2)
            {
                differs = true;
            }
        }
    }
    assert!(
        differs,
        "the captured environment must visibly change the reflection compared to the analytic fallback: analytic={:?} ibl={:?}",
        analytic.pixel(32, 32),
        ibl.pixel(32, 32)
    );
    harness.finish();
}

/// Normal maps perturb the shading normal through the vertex tangent basis:
/// a tangent-space normal tilted toward +X darkens a surface lit from +Z.
#[test]
fn normal_map_perturbs_shading_normal_through_tangent_basis() {
    let tilted = solid_texture([255, 128, 128, 255]);
    let Some(mut harness) =
        PbrHarness::new_with_textures(false, &[(PREVIEW_NORMAL_TEXTURE_ASSET_ID, tilted)])
    else {
        return;
    };
    let mut mapped = harness.material();
    mapped
        .set_override("normalEnabled", MaterialValue::Int(1))
        .unwrap();
    harness.set_right_material(mapped);
    let pixels = harness.render();
    let flat_pixel = pixels.pixel(31, 32);
    let tilted_pixel = pixels.pixel(32, 32);
    let luminance = |pixel: [u8; 4]| {
        0.2126 * f32::from(pixel[0]) + 0.7152 * f32::from(pixel[1]) + 0.0722 * f32::from(pixel[2])
    };
    assert!(
        luminance(tilted_pixel) + 12.0 < luminance(flat_pixel),
        "a normal tilted away from the light must darken the surface: flat={flat_pixel:?} tilted={tilted_pixel:?}"
    );
    harness.finish();
}

/// ORM channel selectors read the declared channels: G drives roughness (a
/// near-zero green channel produces a sharp highlight) and B drives metallic
/// (a zero blue channel keeps the diffuse lobe while a full blue channel drops
/// it).
#[test]
fn orm_channel_selectors_drive_roughness_and_metallic() {
    // G = 64/255 maps to a roughness of ~0.25 through the channel selector.
    let glossy_dielectric = solid_texture([255, 64, 0, 255]);
    let Some(mut harness) =
        PbrHarness::new_with_textures(false, &[(PREVIEW_ORM_TEXTURE_ASSET_ID, glossy_dielectric)])
    else {
        return;
    };
    let mut material = harness.material();
    material
        .set_override("metallic", MaterialValue::Scalar(1.0))
        .unwrap();
    material
        .set_override("roughness", MaterialValue::Scalar(1.0))
        .unwrap();
    material
        .set_override("metallicChannel", MaterialValue::Int(2))
        .unwrap();
    material
        .set_override("roughnessChannel", MaterialValue::Int(1))
        .unwrap();
    material
        .set_override("occlusionChannel", MaterialValue::Int(0))
        .unwrap();
    harness.set_right_material(material);
    let pixels = harness.render();
    let baseline = pixels.pixel(31, 32);
    let glossy = pixels.pixel(32, 32);
    assert!(
        glossy[0] > 200,
        "G=64 should drive roughness to ~0.25 and concentrate the highlight: {glossy:?}"
    );
    assert!(
        baseline[0] < 150,
        "baseline roughness should stay spread: {baseline:?}"
    );
    harness.finish();

    let rough_dielectric = solid_texture([255, 255, 0, 255]);
    let Some(mut harness) =
        PbrHarness::new_with_textures(false, &[(PREVIEW_ORM_TEXTURE_ASSET_ID, rough_dielectric)])
    else {
        return;
    };
    let mut material = harness.material();
    material
        .set_override("metallic", MaterialValue::Scalar(1.0))
        .unwrap();
    material
        .set_override("roughness", MaterialValue::Scalar(1.0))
        .unwrap();
    material
        .set_override("metallicChannel", MaterialValue::Int(2))
        .unwrap();
    material
        .set_override("roughnessChannel", MaterialValue::Int(1))
        .unwrap();
    harness.set_right_material(material);
    let pixels = harness.render();
    let dielectric = pixels.pixel(32, 32);
    harness.finish();

    let rough_metal = solid_texture([255, 255, 255, 255]);
    let Some(mut harness) =
        PbrHarness::new_with_textures(false, &[(PREVIEW_ORM_TEXTURE_ASSET_ID, rough_metal)])
    else {
        return;
    };
    let mut material = harness.material();
    material
        .set_override("metallic", MaterialValue::Scalar(1.0))
        .unwrap();
    material
        .set_override("roughness", MaterialValue::Scalar(1.0))
        .unwrap();
    material
        .set_override("metallicChannel", MaterialValue::Int(2))
        .unwrap();
    material
        .set_override("roughnessChannel", MaterialValue::Int(1))
        .unwrap();
    harness.set_right_material(material);
    let pixels = harness.render();
    let metal = pixels.pixel(32, 32);
    harness.finish();

    assert!(
        dielectric[0] > metal[0] + 20,
        "B=0 dielectric keeps its diffuse lobe while B=1 metal drops it: dielectric={dielectric:?} metal={metal:?}"
    );
}

/// Occlusion attenuates only the indirect environment term; direct sunlight
/// still reaches the occluded surface.
#[test]
fn occlusion_channel_darkens_indirect_light_only() {
    let occluded = solid_texture([0, 255, 0, 255]);
    let Some(mut harness) =
        PbrHarness::new_with_textures(false, &[(PREVIEW_ORM_TEXTURE_ASSET_ID, occluded)])
    else {
        return;
    };
    let mut material = harness.material();
    material
        .set_override("occlusionChannel", MaterialValue::Int(0))
        .unwrap();
    harness.set_right_material(material);
    let pixels = harness.render();
    let unoccluded = pixels.pixel(31, 32);
    let occluded_pixel = pixels.pixel(32, 32);
    let sum = |pixel: [u8; 4]| u32::from(pixel[0]) + u32::from(pixel[1]) + u32::from(pixel[2]);
    assert!(
        sum(occluded_pixel) + 8 < sum(unoccluded),
        "occlusion must darken the indirect term: unoccluded={unoccluded:?} occluded={occluded_pixel:?}"
    );
    assert!(
        occluded_pixel[0] > 20,
        "direct sunlight must keep lighting the occluded surface: {occluded_pixel:?}"
    );
    harness.finish();
}

/// Emissive maps add material-authored radiance independent of scene lights.
#[test]
fn emissive_map_adds_light_to_lit_surface() {
    let white = solid_texture([255, 255, 255, 255]);
    let Some(mut harness) =
        PbrHarness::new_with_textures(false, &[(PREVIEW_EMISSIVE_TEXTURE_ASSET_ID, white)])
    else {
        return;
    };
    let mut material = harness.material();
    material
        .set_override("emissiveEnabled", MaterialValue::Int(1))
        .unwrap();
    material
        .set_override("emissiveColor", MaterialValue::Color([1.0, 0.0, 0.0, 1.0]))
        .unwrap();
    material
        .set_override("emissiveStrength", MaterialValue::Scalar(2.0))
        .unwrap();
    harness.set_right_material(material);
    let pixels = harness.render();
    let lit = pixels.pixel(31, 32);
    let emissive = pixels.pixel(32, 32);
    assert!(
        emissive[0] > lit[0].saturating_add(40),
        "emissive red must raise the red channel: lit={lit:?} emissive={emissive:?}"
    );
    assert!(
        emissive[1].abs_diff(lit[1]) <= 3 && emissive[2].abs_diff(lit[2]) <= 3,
        "a pure red emissive map must not change green or blue: lit={lit:?} emissive={emissive:?}"
    );
    harness.finish();
}

/// Missing texture references bind neutral 1x1 placeholders instead of failing
/// binding: a material whose textures are absent shades like one with those
/// features disabled.
#[test]
fn missing_textures_bind_neutral_placeholders() {
    let Some(mut harness) = PbrHarness::new() else {
        return;
    };
    let mut material = harness.material();
    material
        .set_override(
            "albedo",
            MaterialValue::Resource("texture:999999999".to_string()),
        )
        .unwrap();
    material
        .set_override("normalEnabled", MaterialValue::Int(1))
        .unwrap();
    material
        .set_override("emissiveEnabled", MaterialValue::Int(1))
        .unwrap();
    material
        .set_override("emissiveColor", MaterialValue::Color([1.0, 0.0, 0.0, 1.0]))
        .unwrap();
    material
        .set_override("metallicChannel", MaterialValue::Int(2))
        .unwrap();
    material
        .set_override("roughnessChannel", MaterialValue::Int(1))
        .unwrap();
    material
        .set_override("occlusionChannel", MaterialValue::Int(0))
        .unwrap();
    harness.set_right_material(material);
    let pixels = harness.render();
    let reference = pixels.pixel(31, 32);
    let fallback = pixels.pixel(32, 32);
    for channel in 0..4 {
        assert!(
            fallback[channel].abs_diff(reference[channel]) <= 3,
            "missing textures must shade like neutral defaults: reference={reference:?} fallback={fallback:?}"
        );
    }
    harness.finish();
}

/// Dense cloud cover must darken the directional light through the cloud
/// shadow map while the rest of the shading path stays intact.
#[test]
fn cloud_shadow_darkens_directional_light() {
    let Some(mut harness) = PbrHarness::new_with_clouds() else {
        return;
    };
    let lit = harness.render();

    let mut parameters = harness.renderer.sky_parameters();
    parameters.cloud_enabled = true;
    parameters.cloud_coverage = 0.95;
    parameters.cloud_density = 1.0;
    parameters.cloud_shadow_strength = 1.0;
    parameters.cloud_shadow_region = 4.0;
    harness.renderer.set_sky_parameters(parameters);
    let mut packet = scene_packet();
    packet.frame_number = 2;
    harness.renderer.set_frame_packet(packet);
    let shadowed = harness.render();

    let mut darker = 0;
    let mut sampled = 0;
    for y in (2..64).step_by(4) {
        for x in (2..64).step_by(4) {
            let before = lit.pixel(x, y);
            let after = shadowed.pixel(x, y);
            let before_sum = i32::from(before[0]) + i32::from(before[1]) + i32::from(before[2]);
            let after_sum = i32::from(after[0]) + i32::from(after[1]) + i32::from(after[2]);
            sampled += 1;
            if after_sum + 12 < before_sum {
                darker += 1;
            }
        }
    }
    assert!(
        darker * 4 >= sampled * 3,
        "cloud shadow should darken most lit surface samples: darker={darker}/{sampled}, lit={:?}, shadowed={:?}",
        lit.pixel(32, 32),
        shadowed.pixel(32, 32)
    );
    harness.finish();
}

/// The visible sky must follow the engine's Z-up world and Vulkan clip-space
/// orientation: with a horizontal front-view camera, the clear sky is brighter
/// above the horizon than below it, and clouds only change pixels in the upper
/// sky band.
#[test]
fn sky_projection_places_clouds_above_horizon() {
    let Some(mut harness) = PbrHarness::new_with_clouds() else {
        return;
    };
    let mut packet = sky_only_packet(1);
    harness.renderer.set_frame_packet(packet.clone());
    let clear = harness.render();

    let mut parameters = harness.renderer.sky_parameters();
    parameters.cloud_enabled = true;
    parameters.cloud_coverage = 0.9;
    parameters.cloud_density = 1.0;
    harness.renderer.set_sky_parameters(parameters);
    packet.frame_number = 2;
    harness.renderer.set_frame_packet(packet);
    let cloudy = harness.render();

    let row_luminance = |image: &Readback, row: u32| -> f32 {
        (0..image.width)
            .map(|x| {
                let pixel = image.pixel(x, row);
                0.2126 * f32::from(pixel[0])
                    + 0.7152 * f32::from(pixel[1])
                    + 0.0722 * f32::from(pixel[2])
            })
            .sum::<f32>()
            / image.width as f32
    };

    let clear_top = row_luminance(&clear, 2);
    let clear_bottom = row_luminance(&clear, 61);
    assert!(
        clear_top > clear_bottom + 8.0,
        "clear sky must be brighter above the horizon than below it: top {clear_top}, bottom {clear_bottom}"
    );

    let changed_top = (0..8).any(|y| (0..64).any(|x| clear.pixel(x, y) != cloudy.pixel(x, y)));
    let changed_bottom = (56..64).any(|y| (0..64).any(|x| clear.pixel(x, y) != cloudy.pixel(x, y)));
    assert!(changed_top, "clouds must change the upper sky band");
    assert!(
        !changed_bottom,
        "clouds must not appear in the ground band below the horizon"
    );
    harness.finish();
}

fn sky_only_packet(frame_number: u64) -> RenderFramePacket {
    let eye = Vec3::new(0.0, -4.5, 0.8);
    let target = Vec3::new(0.0, 0.0, 0.9);
    let up = Vec3::new(0.0, 0.0, 1.0);
    let view = look_at_rh_zup(eye, target, up).unwrap();
    let projection = perspective_rh_reverse_z(45.0f32.to_radians(), 1.0, 0.1, Some(100.0)).unwrap();
    let view_proj = projection * view;
    RenderFramePacket {
        frame_number,
        time_seconds: 0.0,
        delta_seconds: 0.016,
        reset_history: false,
        views: vec![RenderView {
            view_id: 0,
            view_proj,
            world_position: eye,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            items: Vec::new(),
            shadow_casters: Vec::new(),
            lights: vec![RenderLight::Directional {
                direction: Vec3::new(0.4, 0.8, 0.6),
                color: Vec3::new(1.0, 0.95, 0.9),
                intensity: 1.25,
            }],
            previous_view_proj: view_proj,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
        }],
        stats: RenderExtractStats::default(),
    }
}

struct PbrHarness {
    instance: Instance,
    device: Device,
    queue: QueueHandle,
    renderer: ForwardSceneRenderer,
    pipeline: ForwardPipeline,
    plan: ExecutionPlan,
    resolution: ResolutionPlan,
    target: TextureHandle,
    primary: MaterialInstance,
    sky_capture: Option<SkyEnvironmentCapture>,
}

struct Readback {
    data: Vec<u8>,
    width: u32,
}

impl Readback {
    fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let offset = ((y * self.width + x) * 4) as usize;
        [
            self.data[offset],
            self.data[offset + 1],
            self.data[offset + 2],
            self.data[offset + 3],
        ]
    }
}

impl PbrHarness {
    fn new() -> Option<Self> {
        Self::new_with_options(false)
    }

    fn new_with_clouds() -> Option<Self> {
        Self::new_with_options(true)
    }

    fn new_with_options(clouds: bool) -> Option<Self> {
        Self::new_with_textures(clouds, &[])
    }

    fn new_with_textures(clouds: bool, extra_textures: &[(u64, RawTexture)]) -> Option<Self> {
        let instance = match resonate_rhi_vulkan::create_instance_with_validation(true) {
            Ok(instance) => instance,
            Err(RhiError::BackendUnavailable(_)) => {
                eprintln!("skipping PBR Vulkan test: no Vulkan loader");
                return None;
            }
            Err(error) => panic!("unexpected Vulkan instance error: {error}"),
        };
        if instance.adapters().is_empty() {
            eprintln!("skipping PBR Vulkan test: no Vulkan physical devices");
            return None;
        }
        let compiler = match SlangCompiler::discover() {
            Ok(compiler) => compiler,
            Err(ShaderCompileError::SlangcNotFound(_)) => {
                eprintln!("skipping PBR Vulkan test: slangc not found");
                return None;
            }
            Err(error) => panic!("unexpected slangc discovery error: {error}"),
        };
        let device = instance
            .create_device(
                0,
                DeviceDesc {
                    enable_validation: true,
                },
            )
            .unwrap();
        let queue = device.create_queue(QueueKind::Graphics).unwrap();
        let shaders = compile_scene_shaders(&compiler);
        let shadow_shader = compile_shadow_shader(&compiler);
        let sky_shaders = clouds.then(|| compile_sky_scene_shaders(&compiler));
        // `forward.rmat` is the textured preview material (ORM channels and
        // sample texture asset IDs). The tests upload their own textures under
        // asset ID 2, so pin the untextured baseline: dielectric scalars, no
        // channel selectors and the uploaded texture as albedo.
        let mut primary =
            MaterialInstance::new(parse_material_str("preview.rmat", MATERIAL_XML).unwrap())
                .unwrap();
        primary
            .set_override("albedo", MaterialValue::Resource("texture:2".to_string()))
            .unwrap();
        primary
            .set_override("metallic", MaterialValue::Scalar(0.0))
            .unwrap();
        primary
            .set_override("roughness", MaterialValue::Scalar(0.6))
            .unwrap();
        primary
            .set_override("metallicChannel", MaterialValue::Int(-1))
            .unwrap();
        primary
            .set_override("roughnessChannel", MaterialValue::Int(-1))
            .unwrap();
        primary
            .set_override("occlusionChannel", MaterialValue::Int(-1))
            .unwrap();
        primary
            .set_override("normalEnabled", MaterialValue::Int(0))
            .unwrap();
        primary
            .set_override("emissiveEnabled", MaterialValue::Int(0))
            .unwrap();

        let extent = ViewportExtent {
            width: 64,
            height: 64,
        };
        let pipeline = ForwardPipeline::build(
            ForwardPipelineConfig::new(TextureFormat::Rgba8Unorm, TextureFormat::D32Float)
                .with_path(ForwardPath::SinglePass)
                .with_directional_shadow(true)
                .with_sky(clouds)
                .with_clouds(clouds),
        )
        .unwrap();
        let (plan, resolution) = pipeline.compile(extent, &device.caps()).unwrap();
        let target = device
            .create_texture(TextureDesc {
                dimension: TextureDimension::D2,
                width: extent.width,
                height: extent.height,
                depth_or_layers: 1,
                mip_levels: 1,
                sample_count: 1,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
                memory: MemoryKind::DeviceLocal,
                initial_state: TextureState::new(
                    PipelineStage::NONE,
                    AccessFlags::NONE,
                    TextureLayout::Undefined,
                ),
            })
            .unwrap();
        let mut textures = GpuTextureCache::new();
        textures
            .upload(
                &device,
                queue,
                2,
                &RawTexture::new(1, 1, RawTextureFormat::Rgba8Unorm, vec![255, 255, 255, 255])
                    .unwrap(),
            )
            .unwrap();
        for (asset_id, texture) in extra_textures {
            textures.upload(&device, queue, *asset_id, texture).unwrap();
        }
        let mut renderer = ForwardSceneRenderer::new(
            &device,
            queue,
            shaders,
            primary.clone(),
            textures,
            Vec::new(),
            pipeline.forward_pass(),
        )
        .unwrap();
        renderer.set_shadow_shader(&device, shadow_shader).unwrap();
        renderer.set_shadow_pass(pipeline.shadow_pass());
        if let Some((vertex, fragment, cloud_shadow)) = sky_shaders {
            renderer.set_sky_pass(pipeline.sky_pass());
            renderer
                .set_sky_shader(&device, vertex.clone(), fragment)
                .unwrap();
            renderer
                .set_cloud_shadow_shader(&device, vertex, cloud_shadow)
                .unwrap();
            renderer.set_cloud_shadow_pass(pipeline.cloud_shadow_pass());
            renderer.set_sky_parameters(SkyParameters {
                cloud_enabled: false,
                ..Default::default()
            });
        }
        renderer.set_scene_viewport(extent);
        renderer
            .upload_mesh(&device, 1, &quad(-1.0, -0.01))
            .unwrap();
        renderer.upload_mesh(&device, 2, &quad(0.01, 1.0)).unwrap();
        renderer.set_frame_packet(scene_packet());
        renderer.set_material(&device, 2, primary.clone()).unwrap();

        Some(Self {
            instance,
            device,
            queue,
            renderer,
            pipeline,
            plan,
            resolution,
            target,
            primary,
            sky_capture: None,
        })
    }

    /// Capture the procedural sky with the same sun as the scene packet.
    fn capture_environment(&mut self) -> Option<resonate_render::pipeline::SkyEnvironment> {
        let compiler = SlangCompiler::discover().ok()?;
        let (vertex, capture, prefilter_vertex, prefilter_fragment) =
            compile_sky_shaders(&compiler);
        let mut capture = SkyEnvironmentCapture::new(
            &self.device,
            &vertex,
            &capture,
            &prefilter_vertex,
            &prefilter_fragment,
            SkyEnvironmentDesc::new(32, 16, 4),
        )
        .unwrap();
        let view = scene_packet().views.remove(0);
        let environment = capture.capture(&self.device, self.queue, &view).unwrap();
        self.sky_capture = Some(capture);
        Some(environment)
    }

    fn material(&self) -> MaterialInstance {
        self.primary.clone()
    }

    fn set_right_material(&mut self, material: MaterialInstance) {
        self.renderer
            .set_material(&self.device, 2, material)
            .unwrap();
    }

    fn render(&mut self) -> Readback {
        let shadow_resource = self
            .pipeline
            .shadow_map_resource()
            .expect("directional shadow pass must expose the atlas");
        let shadow_atlas = self
            .renderer
            .shadow_map_texture()
            .expect("shadow atlas must exist");
        let mut external = BTreeMap::new();
        external.insert(
            self.pipeline.present_resource(),
            GpuResource::Texture(self.target),
        );
        external.insert(shadow_resource, GpuResource::Texture(shadow_atlas));
        if let Some(cloud_shadow_resource) = self.pipeline.cloud_shadow_resource() {
            let cloud_shadow_texture = self
                .renderer
                .cloud_shadow_texture()
                .expect("cloud shadow pass must expose its map");
            external.insert(
                cloud_shadow_resource,
                GpuResource::Texture(cloud_shadow_texture),
            );
        }
        let frame = RenderExecutor::execute(
            &self.device,
            RenderQueues::new(self.queue),
            self.pipeline.graph(),
            &self.plan,
            &self.resolution,
            &external,
            &mut self.renderer,
        )
        .unwrap();
        if let Some((fence, value)) = frame.completion_fence() {
            self.device.wait_fence(fence, value).unwrap();
        }
        frame.destroy(&self.device).unwrap();
        let data = read_texture(
            &self.device,
            self.queue,
            self.target,
            64,
            64,
            TextureState::new(
                PipelineStage::ALL_COMMANDS,
                AccessFlags::NONE,
                TextureLayout::PresentSrc,
            ),
        );
        Readback { data, width: 64 }
    }

    fn finish(self) {
        let Self {
            instance,
            device,
            queue,
            renderer,
            target,
            sky_capture,
            ..
        } = self;
        renderer.destroy(&device).unwrap();
        if let Some(capture) = sky_capture {
            capture.destroy(&device).unwrap();
        }
        device.destroy_texture(target).unwrap();
        device.destroy_queue(queue).unwrap();
        if let Some(vulkan) = resonate_rhi_vulkan::vulkan_instance(&instance)
            && let Some(report) = vulkan.validation_report()
        {
            assert_eq!(
                report.error_count(),
                0,
                "unexpected validation errors in the PBR chain: {:?}",
                report.last_message()
            );
        }
    }
}

fn compile_scene_shaders(compiler: &SlangCompiler) -> MaterialShaderPair {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("forward.slang");
    std::fs::write(&path, SCENE_SHADER_SOURCE).unwrap();
    let vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            "forward",
            "vsMain",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            "forward",
            "fsMain",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    MaterialShaderPair::new(vertex, fragment).unwrap()
}

fn compile_sky_shaders(
    compiler: &SlangCompiler,
) -> (CookedShader, CookedShader, CookedShader, CookedShader) {
    let temp = tempfile::tempdir().unwrap();
    let sky_path = temp.path().join("sky.slang");
    std::fs::write(&sky_path, SKY_SHADER_SOURCE).unwrap();
    let prefilter_path = temp.path().join("sky_prefilter.slang");
    std::fs::write(&prefilter_path, SKY_PREFILTER_SHADER_SOURCE).unwrap();
    let vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &sky_path,
            "sky",
            "vsSky",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let capture = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &sky_path,
            "sky_capture",
            "fsSkyCapture",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    let prefilter_vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &prefilter_path,
            "sky_prefilter",
            "vsSkyPrefilter",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let prefilter_fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &prefilter_path,
            "sky_prefilter",
            "fsSkyPrefilter",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    (vertex, capture, prefilter_vertex, prefilter_fragment)
}

fn compile_sky_scene_shaders(
    compiler: &SlangCompiler,
) -> (CookedShader, CookedShader, CookedShader) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("sky.slang");
    std::fs::write(&path, SKY_SHADER_SOURCE).unwrap();
    let vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            "sky",
            "vsSky",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            "sky",
            "fsSky",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    let cloud_shadow = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            "sky_cloud_shadow",
            "fsCloudShadow",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    (vertex, fragment, cloud_shadow)
}

fn compile_shadow_shader(compiler: &SlangCompiler) -> CookedShader {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("shadow.slang");
    std::fs::write(&path, SHADOW_SHADER_SOURCE).unwrap();
    compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            "shadow",
            "vsShadow",
            ShaderStageKind::Vertex,
        ))
        .unwrap()
}

/// Axis-aligned quad spanning [x0, x1] on X and the full screen height.
fn quad(x0: f32, x1: f32) -> RawMesh {
    RawMesh::new(
        vec![
            RawVertex {
                position: [x0, -1.0, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [x1, -1.0, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [x1, 1.0, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [x0, 1.0, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
        ],
        vec![0, 1, 2, 0, 2, 3],
    )
    .unwrap()
}

/// Two side-by-side quads (left uses material 1, right uses material 2) under a
/// directional light aligned with the view so the GGX highlight sits at screen
/// center for both halves.
fn scene_packet() -> RenderFramePacket {
    RenderFramePacket {
        frame_number: 1,
        time_seconds: 0.0,
        delta_seconds: 0.016,
        reset_history: false,
        views: vec![RenderView {
            view_id: 0,
            view_proj: Mat4::IDENTITY,
            world_position: Vec3::new(0.0, 0.0, 2.0),
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            items: vec![
                RenderItem {
                    entity: 1,
                    mesh_asset_id: 1,
                    material_asset_id: 1,
                    transform: Mat4::IDENTITY,
                    previous_transform: Mat4::IDENTITY,
                    bounds_center: Vec3::ZERO,
                    bounds_radius: 1.0,
                    flags: 0,
                },
                RenderItem {
                    entity: 2,
                    mesh_asset_id: 2,
                    material_asset_id: 2,
                    transform: Mat4::IDENTITY,
                    previous_transform: Mat4::IDENTITY,
                    bounds_center: Vec3::ZERO,
                    bounds_radius: 1.0,
                    flags: 0,
                },
            ],
            shadow_casters: Vec::new(),
            lights: vec![RenderLight::Directional {
                direction: Vec3::new(0.05, 0.0, 1.0),
                color: Vec3::new(1.0, 1.0, 1.0),
                intensity: 1.0,
            }],
            previous_view_proj: Mat4::IDENTITY,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
        }],
        stats: RenderExtractStats::default(),
    }
}

fn read_texture(
    device: &Device,
    queue: QueueHandle,
    texture: TextureHandle,
    width: u32,
    height: u32,
    previous: TextureState,
) -> Vec<u8> {
    let bytes_per_row = width * 4;
    let size = bytes_per_row as u64 * height as u64;
    let buffer = device
        .create_buffer(BufferDesc {
            size,
            usage: BufferUsage::COPY_DST,
            memory: MemoryKind::Readback,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    let pool = device
        .create_command_pool(CommandPoolDesc {
            queue: QueueKind::Graphics,
            thread: 0,
            frame_slot: 0,
        })
        .unwrap();
    let list = device.create_command_list(pool).unwrap();
    device.begin_command_list(list).unwrap();
    {
        let transfer = device.begin_transfer_encoder(list).unwrap();
        transfer
            .barrier(&[Barrier::Texture(TextureBarrier {
                texture,
                range: SubresourceRange::new(0, 1, 0, 1),
                sync_before: previous.stage,
                sync_after: PipelineStage::TRANSFER,
                access_before: previous.access,
                access_after: AccessFlags::TRANSFER_READ,
                layout_before: previous.layout,
                layout_after: TextureLayout::TransferSrcOptimal,
                flags: BarrierFlags::NONE,
            })])
            .unwrap();
        transfer
            .copy_texture_to_buffer(BufferTextureCopy {
                buffer,
                buffer_offset: 0,
                bytes_per_row,
                rows_per_image: height,
                texture: TextureSubresourceRegion {
                    texture,
                    mip_level: 0,
                    array_layer: 0,
                    origin: TextureOrigin::ZERO,
                    extent: TextureExtent::new(width, height, 1),
                },
            })
            .unwrap();
        transfer.end().unwrap();
    }
    device.end_command_list(list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();
    let mut out = vec![0u8; size as usize];
    {
        let mapping = device.map_buffer(buffer, 0, size).unwrap();
        mapping.invalidate().unwrap();
        out.copy_from_slice(&mapping[..size as usize]);
    }
    device.destroy_fence(fence).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_buffer(buffer).unwrap();
    out
}
