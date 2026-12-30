use std::collections::BTreeMap;

use resonate_math::{Mat4, Vec3, look_at_rh_zup, perspective_rh_reverse_z};
use resonate_render::execution::{GpuResource, RenderExecutor, RenderFrameCache, RenderQueues};
use resonate_render::extract::{
    RenderExtractStats, RenderFramePacket, RenderItem, RenderLight, RenderView, halton_jitter,
};
use resonate_render::graph::ViewportExtent;
use resonate_render::material::{
    MaterialInstance, MaterialShaderPair, MaterialValue, parse_material_str,
};
use resonate_render::mesh::{RawMesh, RawVertex};
use resonate_render::pipeline::{
    ColorPipeline, ForwardPath, ForwardPipeline, ForwardPipelineConfig, ForwardSceneRenderer,
    TaaSettings,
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
const MOTION_SHADER: &str = include_str!("../../../../assets/engine/shaders/motion_vector.slang");
const TAA_SHADER: &str = include_str!("../../../../assets/engine/shaders/taa.slang");
const TONEMAP_SHADER: &str = include_str!("../../../../assets/engine/shaders/tonemap.slang");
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

const WIDTH: u32 = 64;
const HEIGHT: u32 = 64;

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

fn create_texture(device: &Device, format: TextureFormat, usage: TextureUsage) -> TextureHandle {
    device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: WIDTH,
            height: HEIGHT,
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

fn read_texture(device: &Device, queue: QueueHandle, texture: TextureHandle) -> Vec<u8> {
    let bytes_per_row = WIDTH * 4;
    let size = bytes_per_row as u64 * HEIGHT as u64;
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
                rows_per_image: HEIGHT,
                texture: TextureSubresourceRegion {
                    texture,
                    mip_level: 0,
                    array_layer: 0,
                    origin: TextureOrigin::ZERO,
                    extent: TextureExtent::new(WIDTH, HEIGHT, 1),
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

fn pixel(data: &[u8], x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * WIDTH + x) * 4) as usize;
    [
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ]
}

fn luminance(pixel: [u8; 4]) -> u32 {
    u32::from(pixel[0]) + u32::from(pixel[1]) + u32::from(pixel[2])
}

fn bright_centroid(data: &[u8]) -> Option<(f32, f32, u32)> {
    let mut sum_x = 0.0f32;
    let mut sum_y = 0.0f32;
    let mut count = 0u32;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            if luminance(pixel(data, x, y)) > 120 {
                sum_x += x as f32;
                sum_y += y as f32;
                count += 1;
            }
        }
    }
    (count > 0).then(|| (sum_x / count as f32, sum_y / count as f32, count))
}

fn average_brightness(data: &[u8], x0: u32, y0: u32, x1: u32, y1: u32) -> f32 {
    let mut total = 0u32;
    let mut count = 0u32;
    for y in y0..y1 {
        for x in x0..x1 {
            total += luminance(pixel(data, x, y));
            count += 1;
        }
    }
    total as f32 / count.max(1) as f32
}

fn quad() -> RawMesh {
    RawMesh::new(
        vec![
            RawVertex {
                position: [-0.6, -0.6, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [0.6, -0.6, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [0.6, 0.6, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [-0.6, 0.6, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
        ],
        vec![0, 1, 2, 0, 2, 3],
    )
    .unwrap()
}

fn view_for_camera(camera_x: f32) -> (Mat4, Vec3) {
    let eye = Vec3::new(camera_x, 0.0, 2.0);
    let view =
        look_at_rh_zup(eye, Vec3::new(camera_x, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)).unwrap();
    let projection = perspective_rh_reverse_z(60.0f32.to_radians(), 1.0, 0.1, Some(100.0)).unwrap();
    (projection * view, eye)
}

#[allow(clippy::too_many_arguments)]
fn packet_for_frame(
    frame: u64,
    reset_history: bool,
    jitter: [f32; 2],
    previous_jitter: [f32; 2],
    camera_x: f32,
    previous_camera_x: f32,
    transform_x: f32,
    previous_transform_x: f32,
    lights: &[RenderLight],
) -> RenderFramePacket {
    let (view_proj, world_position) = view_for_camera(camera_x);
    let (previous_view_proj, _) = view_for_camera(previous_camera_x);
    let transform = Mat4::from_trs(
        Vec3::new(transform_x, 0.0, 0.0),
        resonate_math::Quat::IDENTITY,
        Vec3::new(1.0, 1.0, 1.0),
    )
    .unwrap();
    let previous_transform = Mat4::from_trs(
        Vec3::new(previous_transform_x, 0.0, 0.0),
        resonate_math::Quat::IDENTITY,
        Vec3::new(1.0, 1.0, 1.0),
    )
    .unwrap();
    RenderFramePacket {
        frame_number: frame,
        time_seconds: frame as f32 * 0.016,
        delta_seconds: 0.016,
        reset_history,
        views: vec![RenderView {
            view_id: 0,
            view_proj,
            previous_view_proj,
            world_position,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            layer_mask: u32::MAX,
            jitter_pixels: jitter,
            previous_jitter_pixels: previous_jitter,
            items: vec![RenderItem {
                entity: 1,
                mesh_asset_id: 1,
                material_asset_id: 1,
                transform,
                previous_transform,
                bounds_center: Vec3::new(transform_x, 0.0, 0.0),
                bounds_radius: 1.0,
                flags: resonate_render::extract::MESH_INSTANCE_VISIBLE
                    | resonate_render::extract::MESH_INSTANCE_CAST_SHADOW,
            }],
            shadow_casters: Vec::new(),
            lights: lights.to_vec(),
        }],
        stats: RenderExtractStats::default(),
    }
}

struct TaaHarness {
    device: Device,
    queue: QueueHandle,
    pipeline: ForwardPipeline,
    plan: resonate_render::graph::ExecutionPlan,
    resolution: resonate_render::graph::ResolutionPlan,
    recorder: ForwardSceneRenderer,
    present: TextureHandle,
    hdr: TextureHandle,
    history: TextureHandle,
    output: TextureHandle,
    history_texture: TextureHandle,
    output_texture: TextureHandle,
    cache: RenderFrameCache,
}

impl TaaHarness {
    fn new(instance: &Instance, compiler: &SlangCompiler) -> Option<Self> {
        let device = instance
            .create_device(
                0,
                DeviceDesc {
                    enable_validation: true,
                },
            )
            .unwrap();
        let queue = device.create_queue(QueueKind::Graphics).unwrap();
        let config = ForwardPipelineConfig::new(TextureFormat::Rgba8Unorm, TextureFormat::D32Float)
            .with_path(ForwardPath::DepthPrepass)
            .with_directional_shadow(true)
            .with_color_pipeline(ColorPipeline::Hdr)
            .with_taa(true);
        let pipeline = ForwardPipeline::build(config).unwrap();
        assert!(pipeline.taa_enabled());
        let viewport = ViewportExtent {
            width: WIDTH,
            height: HEIGHT,
        };
        let (plan, resolution) = pipeline.compile(viewport, &device.caps()).unwrap();
        let present = create_texture(
            &device,
            TextureFormat::Rgba8Unorm,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
        );
        let hdr = create_texture(
            &device,
            TextureFormat::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
        );
        let history = create_texture(
            &device,
            TextureFormat::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
        );
        let output = create_texture(
            &device,
            TextureFormat::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
        );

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
        let mut material = baseline_material();
        material
            .set_override("baseColor", MaterialValue::Color([0.9, 0.2, 0.1, 1.0]))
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
        let mut recorder = ForwardSceneRenderer::new(
            &device,
            queue,
            shaders,
            material,
            textures,
            Vec::new(),
            pipeline.forward_pass(),
        )
        .unwrap();
        recorder.set_depth_prepass_pass(pipeline.depth_prepass_pass());
        let shadow_shader = compile(
            compiler,
            SHADOW_SHADER,
            "shadow.slang",
            "shadow",
            "vsShadow",
            ShaderStageKind::Vertex,
        );
        recorder.set_shadow_shader(&device, shadow_shader).unwrap();
        recorder.set_shadow_pass(pipeline.shadow_pass());
        recorder
            .set_motion_vector_shader(
                &device,
                compile(
                    compiler,
                    MOTION_SHADER,
                    "motion_vector.slang",
                    "motion_vector",
                    "vsMotionVector",
                    ShaderStageKind::Vertex,
                ),
                compile(
                    compiler,
                    MOTION_SHADER,
                    "motion_vector.slang",
                    "motion_vector",
                    "fsMotionVector",
                    ShaderStageKind::Fragment,
                ),
            )
            .unwrap();
        recorder.set_motion_vector_pass(pipeline.motion_vector_pass());
        recorder
            .set_taa_shader(
                &device,
                compile(
                    compiler,
                    TAA_SHADER,
                    "taa.slang",
                    "taa",
                    "vsTaa",
                    ShaderStageKind::Vertex,
                ),
                compile(
                    compiler,
                    TAA_SHADER,
                    "taa.slang",
                    "taa",
                    "fsTaa",
                    ShaderStageKind::Fragment,
                ),
            )
            .unwrap();
        recorder.set_taa_pass(pipeline.taa_pass());
        recorder.set_taa_resources(
            pipeline.hdr_scene_color_resource(),
            pipeline.motion_vector_resource(),
            pipeline.taa_history_resource(),
        );
        recorder.set_scene_color_resource(pipeline.taa_output_resource());
        recorder.set_taa_settings(TaaSettings::default());
        recorder
            .set_tonemap_shader(
                &device,
                compile(
                    compiler,
                    TONEMAP_SHADER,
                    "tonemap.slang",
                    "tonemap",
                    "vsTonemap",
                    ShaderStageKind::Vertex,
                ),
                compile(
                    compiler,
                    TONEMAP_SHADER,
                    "tonemap.slang",
                    "tonemap",
                    "fsTonemap",
                    ShaderStageKind::Fragment,
                ),
            )
            .unwrap();
        recorder.set_tonemap_pass(pipeline.tonemap_pass());
        recorder.set_tonemap_exposure(1.0);
        recorder.set_scene_viewport(viewport);
        recorder.upload_mesh(&device, 1, &quad()).unwrap();
        let shadow = recorder.shadow_map_texture().unwrap();
        let mut initial_external = BTreeMap::new();
        initial_external.insert(pipeline.present_resource(), GpuResource::Texture(present));
        initial_external.insert(
            pipeline.hdr_scene_color_resource().unwrap(),
            GpuResource::Texture(hdr),
        );
        initial_external.insert(
            pipeline.taa_history_resource().unwrap(),
            GpuResource::Texture(history),
        );
        initial_external.insert(
            pipeline.taa_output_resource().unwrap(),
            GpuResource::Texture(output),
        );
        initial_external.insert(
            pipeline.shadow_map_resource().unwrap(),
            GpuResource::Texture(shadow),
        );
        let cache = RenderFrameCache::new(
            &device,
            pipeline.graph(),
            &plan,
            &resolution,
            &initial_external,
        )
        .unwrap();
        Some(Self {
            device,
            queue,
            pipeline,
            plan,
            resolution,
            recorder,
            present,
            hdr,
            history,
            output,
            history_texture: history,
            output_texture: output,
            cache,
        })
    }

    fn render(&mut self, packet: RenderFramePacket) -> Vec<u8> {
        self.recorder.set_frame_packet(packet);
        let shadow = self.recorder.shadow_map_texture().unwrap();
        let mut external = BTreeMap::new();
        external.insert(
            self.pipeline.present_resource(),
            GpuResource::Texture(self.present),
        );
        external.insert(
            self.pipeline.hdr_scene_color_resource().unwrap(),
            GpuResource::Texture(self.hdr),
        );
        external.insert(
            self.pipeline.taa_history_resource().unwrap(),
            GpuResource::Texture(self.history_texture),
        );
        external.insert(
            self.pipeline.taa_output_resource().unwrap(),
            GpuResource::Texture(self.output_texture),
        );
        external.insert(
            self.pipeline.shadow_map_resource().unwrap(),
            GpuResource::Texture(shadow),
        );
        self.cache
            .update(
                &self.device,
                self.pipeline.graph(),
                &self.plan,
                &self.resolution,
                &external,
            )
            .unwrap();
        let commands = RenderExecutor::execute_cached(
            &self.device,
            RenderQueues::new(self.queue),
            self.pipeline.graph(),
            &self.plan,
            &self.cache,
            &mut self.recorder,
        )
        .unwrap();
        if let Some((fence, value)) = commands.completion_fence() {
            self.device.wait_fence(fence, value).unwrap();
        }
        commands.destroy(&self.device).unwrap();
        let output = read_texture(&self.device, self.queue, self.present);
        std::mem::swap(&mut self.history_texture, &mut self.output_texture);
        output
    }

    fn finish(mut self) {
        self.cache
            .release_render_pass_objects(&self.device)
            .unwrap();
        self.recorder.destroy(&self.device).unwrap();
        self.cache.destroy(&self.device).unwrap();
        for texture in [self.present, self.hdr, self.history, self.output] {
            self.device.destroy_texture(texture).unwrap();
        }
        self.device.destroy_queue(self.queue).unwrap();
    }
}

#[test]
fn taa_stabilizes_static_scene_resets_history_and_follows_motion() {
    let Some(instance) = create_validation_instance() else {
        return;
    };
    let Some(compiler) = create_compiler() else {
        return;
    };
    let mut harness = TaaHarness::new(&instance, &compiler).unwrap();
    let lights = vec![RenderLight::Point {
        position: Vec3::new(0.0, 0.0, 1.5),
        radius: 12.0,
        color: Vec3::new(1.0, 1.0, 1.0),
        intensity: 8.0,
    }];

    // Stable scene: accumulate six jittered frames and verify the image stays
    // anchored, the center remains stable, and the background stays dark.
    let mut stable_frames = Vec::new();
    for frame in 1..=6u64 {
        let reset = frame == 1;
        let jitter = halton_jitter(if reset { 1 } else { frame });
        let previous_jitter = if reset {
            jitter
        } else {
            halton_jitter(frame - 1)
        };
        let packet = packet_for_frame(
            frame,
            reset,
            jitter,
            previous_jitter,
            0.0,
            0.0,
            0.0,
            0.0,
            &lights,
        );
        stable_frames.push(harness.render(packet));
    }
    let first = &stable_frames[0];
    let last = stable_frames.last().unwrap();
    let center_first = pixel(first, 32, 32);
    let center_last = pixel(last, 32, 32);
    assert!(
        center_last[3] == 255,
        "center must be opaque: {center_last:?}"
    );
    assert!(
        center_last[0] > 60 && center_last[0] > center_last[1].saturating_add(25),
        "lit warm quad must stay visible through TAA: {center_last:?}"
    );
    for (x, y) in [(2, 2), (61, 2), (2, 61), (61, 61)] {
        let corner = pixel(last, x, y);
        assert!(
            luminance(corner) < 45,
            "background corner ({x},{y}) must stay dark: {corner:?}"
        );
    }
    assert!(
        (luminance(center_first) as i32 - luminance(center_last) as i32).abs() < 60,
        "static center brightness should stay stable: {center_first:?} vs {center_last:?}"
    );
    let edge_a = average_brightness(&stable_frames[3], 14, 16, 22, 48);
    let edge_b = average_brightness(&stable_frames[4], 14, 16, 22, 48);
    assert!(
        (edge_a - edge_b).abs() < 30.0,
        "TAA should suppress temporal shimmer on quad edges: {edge_a} vs {edge_b}"
    );
    let stable_stats = harness.recorder.submission_stats();
    assert_eq!(stable_stats.taa_draw_calls, 1);
    assert_eq!(stable_stats.motion_vector_draw_calls, 1);
    assert_eq!(stable_stats.scene_batches, 1);
    assert_eq!(stable_stats.material_binds, 1);

    // Reset after an object jump: output must equal the current frame, so the
    // old position is background and the new position is lit immediately.
    let mut frame = 7u64;
    let moved_packet = packet_for_frame(
        frame,
        true,
        halton_jitter(1),
        halton_jitter(1),
        0.0,
        0.0,
        0.4,
        0.4,
        &lights,
    );
    let moved = harness.render(moved_packet);
    let old_position = pixel(&moved, 21, 32);
    let new_position = pixel(&moved, 43, 32);
    assert!(
        luminance(old_position) < 50,
        "reset must clear the old object's ghost: {old_position:?}"
    );
    assert!(
        new_position[0] > 60 && new_position[0] > new_position[1].saturating_add(25),
        "reset frame must show the object at its new position: {new_position:?}"
    );

    // Object motion: render a reset reference at x=0, then move the object to
    // x=0.4 while keeping history. Motion vectors must reproject the quad so
    // the newest frame is aligned with its true screen position instead of
    // shifting the whole image or leaving the object behind.
    frame += 1;
    let reference = harness.render(packet_for_frame(
        frame,
        true,
        halton_jitter(1),
        halton_jitter(1),
        0.0,
        0.0,
        0.0,
        0.0,
        &lights,
    ));
    let reference_centroid = bright_centroid(&reference).expect("reference quad is visible");
    assert!((reference_centroid.0 - 32.0).abs() < 2.0);
    frame += 1;
    let jitter = halton_jitter(2);
    let moved_motion = harness.render(packet_for_frame(
        frame,
        false,
        jitter,
        halton_jitter(1),
        0.0,
        0.0,
        0.4,
        0.0,
        &lights,
    ));
    let moved_centroid = bright_centroid(&moved_motion).expect("moving quad is visible");
    let expected_center_x = 32.0 + 0.4 * 27.712_812;
    assert!(
        (moved_centroid.0 - expected_center_x).abs() < 4.0,
        "object motion should align near {expected_center_x}, got {}",
        moved_centroid.0
    );
    assert!(
        moved_centroid.0 > reference_centroid.0 + 5.0,
        "quad should move right with the object transform"
    );
    assert!(
        luminance(pixel(&moved_motion, 2, 2)) < 45,
        "image corners must stay anchored during object motion"
    );

    // Camera pan: keep the object static and move the camera right. The quad
    // should move left by the projected parallax, without full-screen wrapping
    // or a shifted history image.
    frame += 1;
    let camera_reference = harness.render(packet_for_frame(
        frame,
        true,
        halton_jitter(1),
        halton_jitter(1),
        0.0,
        0.0,
        0.0,
        0.0,
        &lights,
    ));
    let camera_reference_centroid =
        bright_centroid(&camera_reference).expect("camera reference quad is visible");
    frame += 1;
    let camera_jitter = halton_jitter(2);
    let panned = harness.render(packet_for_frame(
        frame,
        false,
        camera_jitter,
        halton_jitter(1),
        0.5,
        0.0,
        0.0,
        0.0,
        &lights,
    ));
    let panned_centroid = bright_centroid(&panned).expect("panned quad is visible");
    let expected_panned_x = 32.0 - 0.5 * 27.712_812;
    assert!(
        (panned_centroid.0 - expected_panned_x).abs() < 4.0,
        "camera pan should place the quad near {expected_panned_x}, got {}",
        panned_centroid.0
    );
    assert!(
        panned_centroid.0 < camera_reference_centroid.0 - 8.0,
        "camera moving right should move the static quad left on screen"
    );
    assert!(
        luminance(pixel(&panned, 60, 32)) < 45,
        "right side must clear during camera pan; full-screen misalignment suspected"
    );
    let (_, _, panned_pixels) = bright_centroid(&panned).unwrap();
    assert!(
        (300..1600).contains(&panned_pixels),
        "panned quad coverage should remain plausible, got {panned_pixels}"
    );

    // Releasing cached graph-target views (the resolution/target rebuild path)
    // forces a lazy set recreation and a history reset; the next frame must
    // still show the current camera projection without stale history.
    harness
        .recorder
        .release_target_sources(&harness.device)
        .unwrap();
    frame += 1;
    let after_rebuild = harness.render(packet_for_frame(
        frame,
        false,
        halton_jitter(3),
        camera_jitter,
        0.5,
        0.5,
        0.0,
        0.0,
        &lights,
    ));
    let rebuilt_centroid = bright_centroid(&after_rebuild).expect("quad after history rebuild");
    assert!(
        (rebuilt_centroid.0 - expected_panned_x).abs() < 4.0,
        "history rebuild should keep the panned quad near {expected_panned_x}, got {}",
        rebuilt_centroid.0
    );
    assert!(
        luminance(pixel(&after_rebuild, 60, 32)) < 45,
        "history rebuild must not smear the cleared right side"
    );

    harness.finish();
    if let Some(report) = resonate_rhi_vulkan::vulkan_instance(&instance)
        .and_then(|vulkan| vulkan.validation_report())
    {
        assert_eq!(
            report.error_count(),
            0,
            "unexpected validation errors while running TAA: {:?}",
            report.last_message()
        );
    }
}
