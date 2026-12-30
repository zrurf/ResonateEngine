// Offscreen validation of the SSAO, HDR bloom and point-shadow paths.
//
// The new post-processing targets are transient and have no COPY_SRC usage, so
// these tests read back the final LDR target and compare an enabled frame with
// a disabled frame rendered through an otherwise identical pipeline. The
// directional shadow pass is configured in every case because the forward
// shader statically binds the shadow sampler even when a test only exercises
// another feature.

use std::collections::BTreeMap;

use resonate_math::{Mat4, Vec3};
use resonate_render::execution::{GpuResource, RenderExecutor, RenderFrameCache, RenderQueues};
use resonate_render::extract::{
    MESH_INSTANCE_CAST_SHADOW, MESH_INSTANCE_VISIBLE, RenderExtractStats, RenderFramePacket,
    RenderItem, RenderLight, RenderView,
};
use resonate_render::graph::ViewportExtent;
use resonate_render::material::{
    MaterialInstance, MaterialShaderPair, MaterialValue, parse_material_str,
};
use resonate_render::mesh::{RawMesh, RawVertex};
use resonate_render::pipeline::{
    BloomParameters, ColorPipeline, ForwardPath, ForwardPipeline, ForwardPipelineConfig,
    ForwardSceneRenderer, PointShadowSettings,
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

const FORWARD_SHADER: &str = include_str!("../../../../assets/engine/shaders/forward.slang");
const SHADOW_SHADER: &str = include_str!("../../../../assets/engine/shaders/shadow.slang");
const TONEMAP_SHADER: &str = include_str!("../../../../assets/engine/shaders/tonemap.slang");
const BLOOM_SHADER: &str = include_str!("../../../../assets/engine/shaders/bloom.slang");
const BLOOM_UP_SHADER: &str = include_str!("../../../../assets/engine/shaders/bloom_up.slang");
const SSAO_SHADER: &str = include_str!("../../../../assets/engine/shaders/ssao.slang");
const SSAO_BLUR_SHADER: &str = include_str!("../../../../assets/engine/shaders/ssao_blur.slang");
const MATERIAL_XML: &str = include_str!("../../../../assets/engine/materials/forward.rmat");

/// `forward.rmat` is the textured preview material (ORM channels and sample
/// texture asset IDs). These tests upload their own textures under asset ID 2,
/// so pin the untextured baseline: dielectric scalars, no channel selectors
/// and the uploaded texture as albedo.
fn baseline_material() -> MaterialInstance {
    let mut material =
        MaterialInstance::new(parse_material_str("preview.rmat", MATERIAL_XML).unwrap()).unwrap();
    material
        .set_override("albedo", MaterialValue::Resource("texture:2".to_string()))
        .unwrap();
    material
        .set_override("metallic", MaterialValue::Scalar(0.0))
        .unwrap();
    material
        .set_override("roughness", MaterialValue::Scalar(0.6))
        .unwrap();
    material
        .set_override("metallicChannel", MaterialValue::Int(-1))
        .unwrap();
    material
        .set_override("roughnessChannel", MaterialValue::Int(-1))
        .unwrap();
    material
        .set_override("occlusionChannel", MaterialValue::Int(-1))
        .unwrap();
    material
        .set_override("normalEnabled", MaterialValue::Int(0))
        .unwrap();
    material
        .set_override("emissiveEnabled", MaterialValue::Int(0))
        .unwrap();
    material
}

fn compile(
    compiler: &SlangCompiler,
    source: &str,
    name: &str,
    module: &str,
    entry: &str,
    stage: ShaderStageKind,
) -> CookedShader {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(name);
    std::fs::write(&path, source).unwrap();
    compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(&path, module, entry, stage))
        .unwrap()
}

fn create_validation_instance() -> Option<Instance> {
    match resonate_rhi_vulkan::create_instance_with_validation(true) {
        Ok(instance) if !instance.adapters().is_empty() => Some(instance),
        Ok(_) | Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}

fn create_compiler() -> Option<SlangCompiler> {
    match SlangCompiler::discover() {
        Ok(compiler) => Some(compiler),
        Err(ShaderCompileError::SlangcNotFound(_)) => None,
        Err(error) => panic!("unexpected slangc discovery error: {error}"),
    }
}

fn assert_validation_clean(instance: &Instance) {
    if let Some(vulkan) = resonate_rhi_vulkan::vulkan_instance(instance)
        && let Some(report) = vulkan.validation_report()
    {
        assert_eq!(
            report.error_count(),
            0,
            "validation: {:?}",
            report.last_message()
        );
    }
}

fn create_texture(
    device: &Device,
    width: u32,
    height: u32,
    format: TextureFormat,
    usage: TextureUsage,
) -> TextureHandle {
    device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width,
            height,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format,
            usage,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap()
}

fn read_texture(
    device: &Device,
    queue: QueueHandle,
    texture: TextureHandle,
    width: u32,
    height: u32,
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
                sync_before: PipelineStage::ALL_COMMANDS,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::NONE,
                access_after: AccessFlags::TRANSFER_READ,
                layout_before: TextureLayout::PresentSrc,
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

fn pixel(data: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * width + x) * 4) as usize;
    [
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ]
}

fn quad(x0: f32, y0: f32, x1: f32, y1: f32, z: f32) -> RawMesh {
    RawMesh::new(
        vec![
            RawVertex {
                position: [x0, y0, z],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [x1, y0, z],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [x1, y1, z],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [x0, y1, z],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
        ],
        vec![0, 1, 2, 0, 2, 3],
    )
    .unwrap()
}

fn base_renderer(
    device: &Device,
    queue: QueueHandle,
    compiler: &SlangCompiler,
    pipeline: &ForwardPipeline,
) -> ForwardSceneRenderer {
    let vertex = compile(
        compiler,
        FORWARD_SHADER,
        "forward.slang",
        "forward",
        "vsMain",
        ShaderStageKind::Vertex,
    );
    let fragment = compile(
        compiler,
        FORWARD_SHADER,
        "forward.slang",
        "forward",
        "fsMain",
        ShaderStageKind::Fragment,
    );
    let shaders = MaterialShaderPair::new(vertex, fragment).unwrap();
    let material = baseline_material();
    let mut textures = GpuTextureCache::new();
    textures
        .upload(
            device,
            queue,
            2,
            &RawTexture::new(1, 1, RawTextureFormat::Rgba8Unorm, vec![255, 255, 255, 255]).unwrap(),
        )
        .unwrap();
    ForwardSceneRenderer::new(
        device,
        queue,
        shaders,
        material,
        textures,
        Vec::new(),
        pipeline.forward_pass(),
    )
    .unwrap()
}

fn simple_packet(flags: u32, lights: Vec<RenderLight>) -> RenderFramePacket {
    RenderFramePacket {
        frame_number: 1,
        time_seconds: 0.0,
        delta_seconds: 0.016,
        reset_history: false,
        views: vec![RenderView {
            view_id: 0,
            view_proj: Mat4::IDENTITY,
            world_position: Vec3::ZERO,
            clear_color: [0.0; 4],
            layer_mask: u32::MAX,
            items: vec![RenderItem {
                entity: 1,
                mesh_asset_id: 1,
                material_asset_id: 1,
                transform: Mat4::IDENTITY,
                previous_transform: Mat4::IDENTITY,
                bounds_center: Vec3::ZERO,
                bounds_radius: 2.0,
                flags,
            }],
            shadow_casters: Vec::new(),
            lights,
            previous_view_proj: Mat4::IDENTITY,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
        }],
        stats: RenderExtractStats::default(),
    }
}

#[test]
fn bloom_adds_hdr_halo_to_dark_background() {
    let Some(instance) = create_validation_instance() else {
        return;
    };
    let Some(compiler) = create_compiler() else {
        return;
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
    let width = 64u32;
    let height = 64u32;
    let run = |intensity: f32| -> Vec<u8> {
        let config = ForwardPipelineConfig::new(TextureFormat::Rgba8Unorm, TextureFormat::D32Float)
            .with_path(ForwardPath::SinglePass)
            .with_directional_shadow(true)
            .with_color_pipeline(ColorPipeline::Hdr)
            .with_bloom(true);
        let pipeline = ForwardPipeline::build(config).unwrap();
        let viewport = ViewportExtent { width, height };
        let (plan, resolution) = pipeline.compile(viewport, &device.caps()).unwrap();
        let present = create_texture(
            &device,
            width,
            height,
            TextureFormat::Rgba8Unorm,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
        );
        let hdr = create_texture(
            &device,
            width,
            height,
            TextureFormat::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
        );
        let mut renderer = base_renderer(&device, queue, &compiler, &pipeline);
        let tonemap_vs = compile(
            &compiler,
            TONEMAP_SHADER,
            "tonemap.slang",
            "tonemap",
            "vsTonemap",
            ShaderStageKind::Vertex,
        );
        let tonemap_fs = compile(
            &compiler,
            TONEMAP_SHADER,
            "tonemap.slang",
            "tonemap",
            "fsTonemap",
            ShaderStageKind::Fragment,
        );
        renderer
            .set_tonemap_shader(&device, tonemap_vs, tonemap_fs)
            .unwrap();
        renderer.set_tonemap_pass(pipeline.tonemap_pass());
        let shadow_shader = compile(
            &compiler,
            SHADOW_SHADER,
            "shadow.slang",
            "shadow",
            "vsShadow",
            ShaderStageKind::Vertex,
        );
        renderer.set_shadow_shader(&device, shadow_shader).unwrap();
        renderer.set_shadow_pass(pipeline.shadow_pass());
        let bloom_vs = compile(
            &compiler,
            BLOOM_SHADER,
            "bloom.slang",
            "bloom",
            "vsBloom",
            ShaderStageKind::Vertex,
        );
        let prefilter = compile(
            &compiler,
            BLOOM_SHADER,
            "bloom.slang",
            "bloom",
            "fsBloomPrefilter",
            ShaderStageKind::Fragment,
        );
        let down = compile(
            &compiler,
            BLOOM_SHADER,
            "bloom.slang",
            "bloom",
            "fsBloomDown",
            ShaderStageKind::Fragment,
        );
        let up_vs = compile(
            &compiler,
            BLOOM_UP_SHADER,
            "bloom_up.slang",
            "bloom_up",
            "vsBloomUp",
            ShaderStageKind::Vertex,
        );
        let up = compile(
            &compiler,
            BLOOM_UP_SHADER,
            "bloom_up.slang",
            "bloom_up",
            "fsBloomUp",
            ShaderStageKind::Fragment,
        );
        let composite = compile(
            &compiler,
            BLOOM_UP_SHADER,
            "bloom_up.slang",
            "bloom_up",
            "fsBloomComposite",
            ShaderStageKind::Fragment,
        );
        renderer
            .set_bloom_shaders(&device, bloom_vs, up_vs, prefilter, down, up, composite)
            .unwrap();
        renderer.set_bloom_resources(
            pipeline.bloom_mip_resources(),
            pipeline.bloom_up_resources(),
            pipeline.bloom_composite_resource(),
        );
        renderer.set_bloom_passes(
            pipeline.bloom_prefilter_pass(),
            pipeline.bloom_down_passes(),
            pipeline.bloom_up_passes(),
            pipeline.bloom_composite_pass(),
        );
        renderer.set_bloom_source(&device, Some(hdr)).unwrap();
        renderer.set_bloom_parameters(BloomParameters {
            intensity,
            ..Default::default()
        });
        renderer.set_scene_viewport(viewport);
        renderer
            .upload_mesh(&device, 1, &quad(-1.0, -1.0, 0.0, 1.0, 0.5))
            .unwrap();
        renderer.set_frame_packet(simple_packet(
            MESH_INSTANCE_VISIBLE,
            vec![RenderLight::Directional {
                direction: Vec3::new(0.0, 0.0, 1.0),
                color: Vec3::new(1.0, 1.0, 1.0),
                intensity: 6.0,
            }],
        ));
        let mut external = BTreeMap::new();
        external.insert(pipeline.present_resource(), GpuResource::Texture(present));
        external.insert(
            pipeline.hdr_scene_color_resource().unwrap(),
            GpuResource::Texture(hdr),
        );
        external.insert(
            pipeline.shadow_map_resource().unwrap(),
            GpuResource::Texture(renderer.shadow_map_texture().unwrap()),
        );
        let mut cache =
            RenderFrameCache::new(&device, pipeline.graph(), &plan, &resolution, &external)
                .unwrap();
        let commands = RenderExecutor::execute_cached(
            &device,
            RenderQueues::new(queue),
            pipeline.graph(),
            &plan,
            &cache,
            &mut renderer,
        )
        .unwrap();
        if let Some((fence, value)) = commands.completion_fence() {
            device.wait_fence(fence, value).unwrap();
        }
        commands.destroy(&device).unwrap();
        renderer.release_target_sources(&device).unwrap();
        cache.release_render_pass_objects(&device).unwrap();
        renderer.destroy(&device).unwrap();
        cache.destroy(&device).unwrap();
        let data = read_texture(&device, queue, present, width, height);
        device.destroy_texture(present).unwrap();
        device.destroy_texture(hdr).unwrap();
        data
    };
    let off = run(0.0);
    let on = run(0.25);
    let lit_off = pixel(&off, width, 16, 32);
    let lit_on = pixel(&on, width, 16, 32);
    let mut max_halo_off = 0u8;
    let mut max_halo_on = 0u8;
    for y in 24..40 {
        for x in 34..50 {
            max_halo_off =
                max_halo_off.max(pixel(&off, width, x, y)[..3].iter().copied().max().unwrap());
            max_halo_on =
                max_halo_on.max(pixel(&on, width, x, y)[..3].iter().copied().max().unwrap());
        }
    }
    assert!(lit_off[0] > 40, "lit half should be visible: {lit_off:?}");
    assert!(lit_on[0] > 40, "lit half should be visible: {lit_on:?}");
    assert!(
        max_halo_off <= 2,
        "dark half should stay black without bloom: {max_halo_off}"
    );
    assert!(
        max_halo_on >= max_halo_off + 4,
        "bloom should bleed into the dark half: off={max_halo_off} on={max_halo_on}"
    );
    device.destroy_queue(queue).unwrap();
    assert_validation_clean(&instance);
}

#[test]
fn point_shadow_darkens_occluded_pixels_on_vulkan() {
    let Some(instance) = create_validation_instance() else {
        return;
    };
    let Some(compiler) = create_compiler() else {
        return;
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
    let width = 64u32;
    let height = 64u32;
    let run = |enabled: bool| -> Vec<u8> {
        let config = ForwardPipelineConfig::new(TextureFormat::Rgba8Unorm, TextureFormat::D32Float)
            .with_path(ForwardPath::SinglePass)
            .with_directional_shadow(true)
            .with_point_shadows(enabled, 1, 128);
        let pipeline = ForwardPipeline::build(config).unwrap();
        let viewport = ViewportExtent { width, height };
        let (plan, resolution) = pipeline.compile(viewport, &device.caps()).unwrap();
        let present = create_texture(
            &device,
            width,
            height,
            TextureFormat::Rgba8Unorm,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
        );
        let mut renderer = base_renderer(&device, queue, &compiler, &pipeline);
        let shadow_shader = compile(
            &compiler,
            SHADOW_SHADER,
            "shadow.slang",
            "shadow",
            "vsShadow",
            ShaderStageKind::Vertex,
        );
        renderer.set_shadow_shader(&device, shadow_shader).unwrap();
        renderer.set_shadow_pass(pipeline.shadow_pass());
        if enabled {
            renderer.set_point_shadow_pass(pipeline.point_shadow_pass());
            renderer.set_point_shadow_resource(pipeline.point_shadow_atlas_resource());
            renderer.set_point_shadow_settings(PointShadowSettings {
                enabled: true,
                max_lights: 1,
                face_resolution: 128,
            });
        }
        renderer.set_scene_viewport(viewport);
        let receiver = quad(-0.9, -0.9, 0.9, 0.9, 0.5);
        let caster = quad(0.35, -0.25, 0.55, 0.55, 0.8);
        renderer.upload_mesh(&device, 1, &receiver).unwrap();
        renderer.upload_mesh(&device, 2, &caster).unwrap();
        let mut packet = simple_packet(
            MESH_INSTANCE_VISIBLE,
            vec![RenderLight::Point {
                position: Vec3::new(0.45, 0.0, 1.5),
                radius: 5.0,
                color: Vec3::new(1.0, 1.0, 1.0),
                intensity: 5.0,
            }],
        );
        packet.views[0].items = vec![
            RenderItem {
                entity: 1,
                mesh_asset_id: 1,
                material_asset_id: 1,
                transform: Mat4::IDENTITY,
                bounds_center: Vec3::ZERO,
                bounds_radius: 2.0,
                flags: MESH_INSTANCE_VISIBLE,
                previous_transform: resonate_math::Mat4::IDENTITY,
            },
            RenderItem {
                entity: 2,
                mesh_asset_id: 2,
                material_asset_id: 1,
                transform: Mat4::IDENTITY,
                bounds_center: Vec3::new(0.45, 0.15, 0.8),
                bounds_radius: 0.5,
                flags: MESH_INSTANCE_VISIBLE | MESH_INSTANCE_CAST_SHADOW,
                previous_transform: resonate_math::Mat4::IDENTITY,
            },
        ];
        renderer.set_frame_packet(packet);
        let mut external = BTreeMap::new();
        external.insert(pipeline.present_resource(), GpuResource::Texture(present));
        external.insert(
            pipeline.shadow_map_resource().unwrap(),
            GpuResource::Texture(renderer.shadow_map_texture().unwrap()),
        );
        let mut cache =
            RenderFrameCache::new(&device, pipeline.graph(), &plan, &resolution, &external)
                .unwrap();
        let commands = RenderExecutor::execute_cached(
            &device,
            RenderQueues::new(queue),
            pipeline.graph(),
            &plan,
            &cache,
            &mut renderer,
        )
        .unwrap();
        if let Some((fence, value)) = commands.completion_fence() {
            device.wait_fence(fence, value).unwrap();
        }
        commands.destroy(&device).unwrap();
        renderer.release_target_sources(&device).unwrap();
        cache.release_render_pass_objects(&device).unwrap();
        renderer.destroy(&device).unwrap();
        cache.destroy(&device).unwrap();
        let data = read_texture(&device, queue, present, width, height);
        device.destroy_texture(present).unwrap();
        data
    };
    let off = run(false);
    let on = run(true);
    let mut darker = 0;
    let mut lit = 0;
    for y in 8..56 {
        for x in 8..56 {
            let a = pixel(&off, width, x, y);
            let b = pixel(&on, width, x, y);
            let a_sum = i32::from(a[0]) + i32::from(a[1]) + i32::from(a[2]);
            let b_sum = i32::from(b[0]) + i32::from(b[1]) + i32::from(b[2]);
            if a_sum > 20 && b_sum + 10 < a_sum {
                darker += 1;
            }
            if a_sum > 20 {
                lit += 1;
            }
        }
    }
    let left_off = pixel(&off, width, 10, 32);
    let left_on = pixel(&on, width, 10, 32);
    assert!(
        lit > 100,
        "point light should light the receiver: lit={lit}"
    );
    assert!(
        darker > 0,
        "point shadow should darken occluded pixels: darker={darker}"
    );
    for channel in 0..3 {
        assert!(
            (i32::from(left_off[channel]) - i32::from(left_on[channel])).abs() <= 3,
            "unoccluded receiver should stay lit: off={left_off:?} on={left_on:?}"
        );
    }
    device.destroy_queue(queue).unwrap();
    assert_validation_clean(&instance);
}

#[test]
fn ssao_darkens_occluded_ambient_on_vulkan() {
    let Some(instance) = create_validation_instance() else {
        return;
    };
    let Some(compiler) = create_compiler() else {
        return;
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
    let width = 64u32;
    let height = 64u32;
    let run = |intensity: f32| -> Vec<u8> {
        let config = ForwardPipelineConfig::new(TextureFormat::Rgba8Unorm, TextureFormat::D32Float)
            .with_path(ForwardPath::DepthPrepass)
            .with_directional_shadow(true)
            .with_ssao(true);
        let pipeline = ForwardPipeline::build(config).unwrap();
        assert!(pipeline.ssao_enabled());
        let viewport = ViewportExtent { width, height };
        let (plan, resolution) = pipeline.compile(viewport, &device.caps()).unwrap();
        let present = create_texture(
            &device,
            width,
            height,
            TextureFormat::Rgba8Unorm,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
        );
        let mut renderer = base_renderer(&device, queue, &compiler, &pipeline);
        renderer.set_depth_prepass_pass(pipeline.depth_prepass_pass());
        let shadow_shader = compile(
            &compiler,
            SHADOW_SHADER,
            "shadow.slang",
            "shadow",
            "vsShadow",
            ShaderStageKind::Vertex,
        );
        renderer.set_shadow_shader(&device, shadow_shader).unwrap();
        renderer.set_shadow_pass(pipeline.shadow_pass());
        let ssao_vs = compile(
            &compiler,
            SSAO_SHADER,
            "ssao.slang",
            "ssao",
            "vsSsao",
            ShaderStageKind::Vertex,
        );
        let ssao_fs = compile(
            &compiler,
            SSAO_SHADER,
            "ssao.slang",
            "ssao",
            "fsSsao",
            ShaderStageKind::Fragment,
        );
        let blur_vs = compile(
            &compiler,
            SSAO_BLUR_SHADER,
            "ssao_blur.slang",
            "ssao_blur",
            "vsSsaoBlur",
            ShaderStageKind::Vertex,
        );
        let blur_fs = compile(
            &compiler,
            SSAO_BLUR_SHADER,
            "ssao_blur.slang",
            "ssao_blur",
            "fsSsaoBlur",
            ShaderStageKind::Fragment,
        );
        renderer.set_ssao_shader(&device, ssao_vs, ssao_fs).unwrap();
        renderer
            .set_ssao_blur_shader(&device, blur_vs, blur_fs)
            .unwrap();
        renderer.set_ssao_resources(
            Some(pipeline.depth_resource()),
            pipeline.ssao_raw_resource(),
            pipeline.ssao_resource(),
        );
        renderer.set_ssao_pass(pipeline.ssao_pass());
        renderer.set_ssao_blur_pass(pipeline.ssao_blur_pass());
        renderer.set_ssao_parameters(resonate_render::pipeline::SsaoParameters {
            intensity,
            ..Default::default()
        });
        renderer.set_scene_viewport(viewport);
        let back = quad(-3.0, -3.0, 3.0, 3.0, 0.0);
        let block = quad(-0.55, -0.55, 0.55, 0.55, 1.0);
        renderer.upload_mesh(&device, 1, &back).unwrap();
        renderer.upload_mesh(&device, 2, &block).unwrap();
        let eye = Vec3::new(0.0, 0.0, 3.0);
        let view =
            resonate_math::look_at_rh_zup(eye, Vec3::ZERO, Vec3::new(0.0, 1.0, 0.0)).unwrap();
        let proj = resonate_math::perspective_rh_reverse_z(
            std::f32::consts::FRAC_PI_3,
            1.0,
            0.1,
            Some(100.0),
        )
        .unwrap();
        let mut packet = simple_packet(
            MESH_INSTANCE_VISIBLE,
            vec![RenderLight::Directional {
                direction: Vec3::new(0.0, 0.0, 1.0),
                color: Vec3::new(1.0, 1.0, 1.0),
                intensity: 0.0,
            }],
        );
        packet.views[0].view_proj = proj * view;
        packet.views[0].world_position = eye;
        packet.views[0].items = vec![
            RenderItem {
                entity: 1,
                mesh_asset_id: 1,
                material_asset_id: 1,
                transform: Mat4::IDENTITY,
                bounds_center: Vec3::ZERO,
                bounds_radius: 4.0,
                flags: MESH_INSTANCE_VISIBLE,
                previous_transform: resonate_math::Mat4::IDENTITY,
            },
            RenderItem {
                entity: 2,
                mesh_asset_id: 2,
                material_asset_id: 1,
                transform: Mat4::IDENTITY,
                bounds_center: Vec3::new(0.0, 0.0, 1.0),
                bounds_radius: 1.0,
                flags: MESH_INSTANCE_VISIBLE,
                previous_transform: resonate_math::Mat4::IDENTITY,
            },
        ];
        renderer.set_frame_packet(packet);
        let mut external = BTreeMap::new();
        external.insert(pipeline.present_resource(), GpuResource::Texture(present));
        external.insert(
            pipeline.shadow_map_resource().unwrap(),
            GpuResource::Texture(renderer.shadow_map_texture().unwrap()),
        );
        let mut cache =
            RenderFrameCache::new(&device, pipeline.graph(), &plan, &resolution, &external)
                .unwrap();
        let commands = RenderExecutor::execute_cached(
            &device,
            RenderQueues::new(queue),
            pipeline.graph(),
            &plan,
            &cache,
            &mut renderer,
        )
        .unwrap();
        if let Some((fence, value)) = commands.completion_fence() {
            device.wait_fence(fence, value).unwrap();
        }
        commands.destroy(&device).unwrap();
        renderer.release_target_sources(&device).unwrap();
        cache.release_render_pass_objects(&device).unwrap();
        renderer.destroy(&device).unwrap();
        cache.destroy(&device).unwrap();
        let data = read_texture(&device, queue, present, width, height);
        device.destroy_texture(present).unwrap();
        data
    };
    let off = run(0.0);
    let on = run(1.0);
    let mut darker = 0;
    let mut diff_max = 0i32;
    for y in 4..60 {
        for x in 4..60 {
            let a = pixel(&off, width, x, y);
            let b = pixel(&on, width, x, y);
            let a_sum = i32::from(a[0]) + i32::from(a[1]) + i32::from(a[2]);
            let b_sum = i32::from(b[0]) + i32::from(b[1]) + i32::from(b[2]);
            if a_sum > 15 && b_sum + 8 < a_sum {
                darker += 1;
                diff_max = diff_max.max(a_sum - b_sum);
            }
        }
    }
    assert!(
        darker > 0,
        "SSAO should darken ambient pixels near the occluder"
    );
    assert!(
        diff_max >= 4,
        "SSAO occlusion should be visible, max delta {diff_max}"
    );
    let corner_off = pixel(&off, width, 6, 6);
    let corner_on = pixel(&on, width, 6, 6);
    for channel in 0..3 {
        assert!(
            (i32::from(corner_off[channel]) - i32::from(corner_on[channel])).abs() <= 3,
            "open corner must stay unoccluded: off={corner_off:?} on={corner_on:?}"
        );
    }
    device.destroy_queue(queue).unwrap();
    assert_validation_clean(&instance);
}
