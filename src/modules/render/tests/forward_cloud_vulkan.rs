use std::collections::BTreeMap;

use resonate_math::{Mat4, Vec3, look_at_rh_zup, perspective_rh_reverse_z};
use resonate_render::execution::{GpuResource, RenderExecutor, RenderFrameCache, RenderQueues};
use resonate_render::extract::{
    RenderExtractStats, RenderFramePacket, RenderItem, RenderLight, RenderView,
};
use resonate_render::graph::ViewportExtent;
use resonate_render::material::{
    MaterialInstance, MaterialShaderPair, MaterialValue, parse_material_str,
};
use resonate_render::mesh::{RawMesh, RawVertex};
use resonate_render::pipeline::{
    CloudParameters, ColorPipeline, ForwardPath, ForwardPipeline, ForwardPipelineConfig,
    ForwardSceneRenderer,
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
const CLOUD_SHADER: &str = include_str!("../../../../assets/engine/shaders/cloud.slang");
const MATERIAL_XML: &str = include_str!("../../../../assets/engine/materials/forward.rmat");

const WIDTH: u32 = 64;
const HEIGHT: u32 = 64;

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

fn read_texture_sized(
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

fn region_stats(data: &[u8], x0: u32, y0: u32, x1: u32, y1: u32) -> (f32, f32) {
    let mut total = 0.0f32;
    let mut total_sq = 0.0f32;
    let mut count = 0.0f32;
    for y in y0..y1 {
        for x in x0..x1 {
            let value = luminance(pixel(data, x, y)) as f32;
            total += value;
            total_sq += value * value;
            count += 1.0;
        }
    }
    let count = count.max(1.0);
    let mean = total / count;
    let variance = (total_sq / count - mean * mean).max(0.0);
    (mean, variance.sqrt())
}

fn region_stats_sized(data: &[u8], width: u32, x0: u32, y0: u32, x1: u32, y1: u32) -> (f32, f32) {
    let mut total = 0.0f32;
    let mut total_sq = 0.0f32;
    let mut count = 0.0f32;
    for y in y0..y1 {
        for x in x0..x1 {
            let offset = ((y * width + x) * 4) as usize;
            let value = luminance([
                data[offset],
                data[offset + 1],
                data[offset + 2],
                data[offset + 3],
            ]) as f32;
            total += value;
            total_sq += value * value;
            count += 1.0;
        }
    }
    let count = count.max(1.0);
    let mean = total / count;
    let variance = (total_sq / count - mean * mean).max(0.0);
    (mean, variance.sqrt())
}

fn differing_pixels(first: &[u8], second: &[u8], threshold: i32) -> u32 {
    first
        .as_chunks::<4>()
        .0
        .iter()
        .zip(second.as_chunks::<4>().0.iter())
        .filter(|(left, right)| {
            (i32::from(left[0]) - i32::from(right[0])).abs() > threshold
                || (i32::from(left[1]) - i32::from(right[1])).abs() > threshold
                || (i32::from(left[2]) - i32::from(right[2])).abs() > threshold
        })
        .count() as u32
}

/// Quad in the XZ plane at `y = 0`, facing the camera at negative Y.
fn view_plane_quad() -> RawMesh {
    RawMesh::new(
        vec![
            RawVertex {
                position: [-1.0, 0.0, 0.2],
                normal: [0.0, -1.0, 0.0],
                uv: [0.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [1.0, 0.0, 0.2],
                normal: [0.0, -1.0, 0.0],
                uv: [1.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [1.0, 0.0, 1.8],
                normal: [0.0, -1.0, 0.0],
                uv: [1.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [-1.0, 0.0, 1.8],
                normal: [0.0, -1.0, 0.0],
                uv: [0.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
        ],
        vec![0, 1, 2, 0, 2, 3],
    )
    .unwrap()
}

/// Large quad placed between the camera and the cloud layer.
fn occluder_quad() -> RawMesh {
    RawMesh::new(
        vec![
            RawVertex {
                position: [-6.0, -4.0, -6.0],
                normal: [0.0, -1.0, 0.0],
                uv: [0.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [6.0, -4.0, -6.0],
                normal: [0.0, -1.0, 0.0],
                uv: [1.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [6.0, -4.0, 8.0],
                normal: [0.0, -1.0, 0.0],
                uv: [1.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [-6.0, -4.0, 8.0],
                normal: [0.0, -1.0, 0.0],
                uv: [0.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
        ],
        vec![0, 1, 2, 0, 2, 3],
    )
    .unwrap()
}

fn horizontal_view(aspect: f32) -> (Mat4, Vec3) {
    let eye = Vec3::new(0.0, -6.0, 1.0);
    let view = look_at_rh_zup(eye, Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.0, 0.0, 1.0)).unwrap();
    let projection =
        perspective_rh_reverse_z(60.0f32.to_radians(), aspect, 0.1, Some(100.0)).unwrap();
    (projection * view, eye)
}

fn packet_for_frame(
    frame: u64,
    reset_history: bool,
    time_seconds: f32,
    occluder: bool,
) -> RenderFramePacket {
    packet_for_extent(frame, reset_history, time_seconds, occluder, WIDTH, HEIGHT)
}

fn packet_for_extent(
    frame: u64,
    reset_history: bool,
    time_seconds: f32,
    occluder: bool,
    width: u32,
    height: u32,
) -> RenderFramePacket {
    let (view_proj, world_position) = horizontal_view(width.max(1) as f32 / height.max(1) as f32);
    let transform = Mat4::IDENTITY;
    let mut items = vec![RenderItem {
        entity: 1,
        mesh_asset_id: 1,
        material_asset_id: 1,
        transform,
        previous_transform: transform,
        bounds_center: Vec3::new(0.0, 0.0, 1.0),
        bounds_radius: 2.0,
        flags: resonate_render::extract::MESH_INSTANCE_VISIBLE
            | resonate_render::extract::MESH_INSTANCE_CAST_SHADOW,
    }];
    if occluder {
        items.push(RenderItem {
            entity: 2,
            mesh_asset_id: 2,
            material_asset_id: 1,
            transform,
            previous_transform: transform,
            bounds_center: Vec3::new(0.0, -4.0, 1.0),
            bounds_radius: 8.0,
            flags: resonate_render::extract::MESH_INSTANCE_VISIBLE
                | resonate_render::extract::MESH_INSTANCE_CAST_SHADOW,
        });
    }
    RenderFramePacket {
        frame_number: frame,
        time_seconds,
        delta_seconds: 0.016,
        reset_history,
        views: vec![RenderView {
            view_id: 0,
            view_proj,
            previous_view_proj: view_proj,
            world_position,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            layer_mask: u32::MAX,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
            items,
            shadow_casters: Vec::new(),
            lights: vec![RenderLight::Directional {
                direction: Vec3::new(0.2, -0.8, 0.5),
                color: Vec3::new(1.0, 1.0, 1.0),
                intensity: 1.0,
            }],
        }],
        stats: RenderExtractStats::default(),
    }
}

struct CloudHarness {
    device: Device,
    queue: QueueHandle,
    pipeline: ForwardPipeline,
    plan: resonate_render::graph::ExecutionPlan,
    resolution: resonate_render::graph::ResolutionPlan,
    recorder: ForwardSceneRenderer,
    width: u32,
    height: u32,
    present: TextureHandle,
    hdr: TextureHandle,
    cloud_history: TextureHandle,
    cloud_output: TextureHandle,
    history_texture: TextureHandle,
    output_texture: TextureHandle,
    cache: RenderFrameCache,
}

impl CloudHarness {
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
            .with_clouds(true)
            .with_volumetric_clouds(true);
        let pipeline = ForwardPipeline::build(config).unwrap();
        assert!(pipeline.volumetric_clouds_enabled());
        let viewport = ViewportExtent {
            width: WIDTH,
            height: HEIGHT,
        };
        let (plan, resolution) = pipeline.compile(viewport, &device.caps()).unwrap();
        let present = create_texture(
            &device,
            WIDTH,
            HEIGHT,
            TextureFormat::Rgba8Unorm,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
        );
        let hdr = create_texture(
            &device,
            WIDTH,
            HEIGHT,
            TextureFormat::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
        );
        let cloud_history = create_texture(
            &device,
            WIDTH / 2,
            HEIGHT / 2,
            TextureFormat::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
        );
        let cloud_output = create_texture(
            &device,
            WIDTH / 2,
            HEIGHT / 2,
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
            .set_override("baseColor", MaterialValue::Color([0.9, 0.9, 0.9, 1.0]))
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
        let cloud_vertex = compile(
            compiler,
            CLOUD_SHADER,
            "cloud.slang",
            "cloud",
            "vsCloud",
            ShaderStageKind::Vertex,
        );
        let cloud_march = compile(
            compiler,
            CLOUD_SHADER,
            "cloud.slang",
            "cloud",
            "fsCloudMarch",
            ShaderStageKind::Fragment,
        );
        let cloud_composite = compile(
            compiler,
            CLOUD_SHADER,
            "cloud.slang",
            "cloud",
            "fsCloudComposite",
            ShaderStageKind::Fragment,
        );
        let cloud_shadow = compile(
            compiler,
            CLOUD_SHADER,
            "cloud.slang",
            "cloud_shadow_volumetric",
            "fsCloudShadowVolumetric",
            ShaderStageKind::Fragment,
        );
        recorder
            .set_volumetric_cloud_shaders(
                &device,
                queue,
                cloud_vertex,
                cloud_march,
                cloud_composite,
                cloud_shadow,
            )
            .unwrap();
        recorder.set_volumetric_cloud_resources(
            pipeline.cloud_march_pass(),
            pipeline.cloud_composite_pass(),
            Some(pipeline.depth_resource()),
            pipeline.cloud_history_resource(),
            pipeline.cloud_output_resource(),
        );
        recorder.set_cloud_shadow_pass(pipeline.cloud_shadow_pass());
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
        recorder.set_scene_color_resource(pipeline.hdr_scene_color_resource());
        recorder.set_tonemap_exposure(1.0);
        recorder.set_scene_viewport(viewport);
        recorder
            .upload_mesh(&device, 1, &view_plane_quad())
            .unwrap();
        recorder.upload_mesh(&device, 2, &occluder_quad()).unwrap();
        let cloud = CloudParameters {
            coverage: 0.8,
            march_steps: 32,
            shadow_enabled: true,
            ..CloudParameters::default()
        };
        recorder.set_cloud_parameters(cloud);
        let shadow = recorder.shadow_map_texture().unwrap();
        let cloud_shadow_texture = recorder.cloud_shadow_texture().unwrap();
        let mut initial_external = BTreeMap::new();
        initial_external.insert(pipeline.present_resource(), GpuResource::Texture(present));
        initial_external.insert(
            pipeline.hdr_scene_color_resource().unwrap(),
            GpuResource::Texture(hdr),
        );
        initial_external.insert(
            pipeline.cloud_history_resource().unwrap(),
            GpuResource::Texture(cloud_history),
        );
        initial_external.insert(
            pipeline.cloud_output_resource().unwrap(),
            GpuResource::Texture(cloud_output),
        );
        initial_external.insert(
            pipeline.shadow_map_resource().unwrap(),
            GpuResource::Texture(shadow),
        );
        initial_external.insert(
            pipeline.cloud_shadow_resource().unwrap(),
            GpuResource::Texture(cloud_shadow_texture),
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
            width: WIDTH,
            height: HEIGHT,
            present,
            hdr,
            cloud_history,
            cloud_output,
            history_texture: cloud_history,
            output_texture: cloud_output,
            cache,
        })
    }

    fn external_bindings(&self) -> BTreeMap<resonate_render::graph::ResourceId, GpuResource> {
        let shadow = self.recorder.shadow_map_texture().unwrap();
        let cloud_shadow = self.recorder.cloud_shadow_texture().unwrap();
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
            self.pipeline.cloud_history_resource().unwrap(),
            GpuResource::Texture(self.history_texture),
        );
        external.insert(
            self.pipeline.cloud_output_resource().unwrap(),
            GpuResource::Texture(self.output_texture),
        );
        external.insert(
            self.pipeline.shadow_map_resource().unwrap(),
            GpuResource::Texture(shadow),
        );
        external.insert(
            self.pipeline.cloud_shadow_resource().unwrap(),
            GpuResource::Texture(cloud_shadow),
        );
        external
    }

    /// Mirror the preview's target rebuild: drain renderer-cached views, create
    /// new external targets with ceil half-resolution cloud targets, install
    /// them, retire the old cache content, then destroy the old textures.
    fn resize(&mut self, width: u32, height: u32) {
        self.recorder.release_target_sources(&self.device).unwrap();
        let cloud_width = width.div_ceil(2).max(1);
        let cloud_height = height.div_ceil(2).max(1);
        let present = create_texture(
            &self.device,
            width,
            height,
            TextureFormat::Rgba8Unorm,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
        );
        let hdr = create_texture(
            &self.device,
            width,
            height,
            TextureFormat::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
        );
        let cloud_history = create_texture(
            &self.device,
            cloud_width,
            cloud_height,
            TextureFormat::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
        );
        let cloud_output = create_texture(
            &self.device,
            cloud_width,
            cloud_height,
            TextureFormat::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
        );
        let viewport = ViewportExtent { width, height };
        let (plan, resolution) = self
            .pipeline
            .compile(viewport, &self.device.caps())
            .unwrap();
        self.plan = plan;
        self.resolution = resolution;
        self.recorder.set_scene_viewport(viewport);
        let old = [
            self.present,
            self.hdr,
            self.cloud_history,
            self.cloud_output,
        ];
        self.present = present;
        self.hdr = hdr;
        self.cloud_history = cloud_history;
        self.cloud_output = cloud_output;
        self.history_texture = cloud_history;
        self.output_texture = cloud_output;
        self.width = width;
        self.height = height;
        let external = self.external_bindings();
        self.cache
            .update(
                &self.device,
                self.pipeline.graph(),
                &self.plan,
                &self.resolution,
                &external,
            )
            .unwrap();
        self.cache.drain_retired(&self.device);
        for texture in old {
            self.device.destroy_texture(texture).unwrap();
        }
    }

    fn render(&mut self, packet: RenderFramePacket) -> Vec<u8> {
        self.recorder.set_frame_packet(packet);
        let external = self.external_bindings();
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
        let output = read_texture_sized(
            &self.device,
            self.queue,
            self.present,
            self.width,
            self.height,
        );
        std::mem::swap(&mut self.history_texture, &mut self.output_texture);
        output
    }

    fn finish(mut self) {
        self.cache
            .release_render_pass_objects(&self.device)
            .unwrap();
        self.recorder.destroy(&self.device).unwrap();
        self.cache.destroy(&self.device).unwrap();
        for texture in [
            self.present,
            self.hdr,
            self.cloud_history,
            self.cloud_output,
        ] {
            self.device.destroy_texture(texture).unwrap();
        }
        self.device.destroy_queue(self.queue).unwrap();
    }
}

#[test]
fn volumetric_clouds_are_visible_and_reset_history_changes_output() {
    let Some(instance) = create_validation_instance() else {
        return;
    };
    let Some(compiler) = create_compiler() else {
        return;
    };
    let mut harness = CloudHarness::new(&instance, &compiler).unwrap();
    let first = harness.render(packet_for_frame(0, true, 0.0, false));
    let (upper_mean, upper_std) = region_stats(&first, 0, 0, WIDTH, HEIGHT / 3);
    let (lower_mean, _) = region_stats(&first, 0, HEIGHT - 8, WIDTH, HEIGHT);
    assert!(
        upper_mean > 30.0,
        "upper sky should contain lit volumetric clouds, mean luminance {upper_mean}"
    );
    assert!(
        upper_std > 8.0,
        "clouds should vary across the upper sky, std {upper_std}"
    );
    assert!(
        lower_mean < 5.0,
        "the region below the horizon must stay clear of clouds, mean {lower_mean}"
    );

    let second = harness.render(packet_for_frame(1, false, 1.0, false));
    assert!(
        differing_pixels(&first, &second, 0) > 0,
        "temporal accumulation with a new frame must change the cloud output"
    );
    let reset_second = harness.render(packet_for_frame(1, true, 1.0, false));
    assert!(
        differing_pixels(&second, &reset_second, 0) > 0,
        "resetting history must change the frame compared to blending history"
    );
    let (reset_mean, _) = region_stats(&reset_second, 0, 0, WIDTH, HEIGHT / 3);
    assert!(
        reset_mean > 30.0,
        "reset frame should still render lit clouds, mean {reset_mean}"
    );
    harness.finish();
}

#[test]
fn volumetric_cloud_shadow_darkens_lit_geometry() {
    let Some(instance) = create_validation_instance() else {
        return;
    };
    let Some(compiler) = create_compiler() else {
        return;
    };
    let mut harness = CloudHarness::new(&instance, &compiler).unwrap();
    let unshadowed = CloudParameters {
        coverage: 0.9,
        march_steps: 32,
        shadow_enabled: false,
        ..CloudParameters::default()
    };
    harness.recorder.set_cloud_parameters(unshadowed);
    let lit = harness.render(packet_for_frame(0, true, 0.0, false));
    let (lit_mean, _) = region_stats(&lit, 24, 24, 40, 40);

    let mut shadowed = unshadowed;
    shadowed.shadow_enabled = true;
    shadowed.shadow_strength = 1.0;
    harness.recorder.set_cloud_parameters(shadowed);
    let dark = harness.render(packet_for_frame(0, true, 0.0, false));
    let (dark_mean, _) = region_stats(&dark, 24, 24, 40, 40);
    assert!(
        dark_mean < lit_mean - 5.0,
        "cloud shadow should darken the lit quad: lit {lit_mean}, shadowed {dark_mean}"
    );
    harness.finish();
}

#[test]
fn geometry_in_front_of_cloud_layer_hides_clouds() {
    let Some(instance) = create_validation_instance() else {
        return;
    };
    let Some(compiler) = create_compiler() else {
        return;
    };
    let mut harness = CloudHarness::new(&instance, &compiler).unwrap();
    let clouds = harness.render(packet_for_frame(0, true, 0.0, false));
    let occluded = harness.render(packet_for_frame(1, true, 0.016, true));
    let (cloud_mean, _) = region_stats(&clouds, 0, 0, WIDTH, HEIGHT / 3);
    let (occluded_mean, occluded_std) = region_stats(&occluded, 0, 0, WIDTH, HEIGHT / 3);
    assert!(
        cloud_mean > 30.0,
        "baseline frame must show clouds, mean {cloud_mean}"
    );
    assert!(
        occluded_std < 12.0,
        "occluding geometry must produce a uniform lit surface, std {occluded_std}"
    );
    assert!(
        differing_pixels(&clouds, &occluded, 4) > WIDTH,
        "the occluder must replace cloud pixels instead of compositing clouds over geometry"
    );
    assert!(
        occluded_mean > 10.0,
        "the occluder should be lit by the directional light, mean {occluded_mean}"
    );
    harness.finish();
}

#[test]
fn target_rebuild_at_odd_extent_releases_views_and_renders_clouds() {
    let Some(instance) = create_validation_instance() else {
        return;
    };
    let Some(compiler) = create_compiler() else {
        return;
    };
    let mut harness = CloudHarness::new(&instance, &compiler).unwrap();
    let initial = harness.render(packet_for_frame(0, true, 0.0, false));
    let (initial_mean, _) = region_stats(&initial, 0, 0, WIDTH, HEIGHT / 3);
    assert!(
        initial_mean > 30.0,
        "initial frame must show lit clouds, mean {initial_mean}"
    );

    // Odd extent: the half-resolution cloud targets round up to 33x25.
    harness.resize(65, 49);
    let odd = harness.render(packet_for_extent(1, true, 0.016, false, 65, 49));
    assert_eq!(odd.len(), 65 * 49 * 4);
    let (odd_mean, odd_std) = region_stats_sized(&odd, 65, 0, 0, 65, 49 / 3);
    assert!(
        odd_mean > 30.0,
        "odd-extent rebuild must still render lit clouds, mean {odd_mean}"
    );
    assert!(
        odd_std > 8.0,
        "odd-extent clouds should vary across the sky, std {odd_std}"
    );

    // Back to an even extent to cover rebuilding in both directions.
    harness.resize(48, 64);
    let even = harness.render(packet_for_extent(2, true, 0.032, false, 48, 64));
    assert_eq!(even.len(), 48 * 64 * 4);
    let (even_mean, _) = region_stats_sized(&even, 48, 0, 0, 48, 64 / 3);
    assert!(
        even_mean > 30.0,
        "even-extent rebuild must still render lit clouds, mean {even_mean}"
    );

    harness.finish();
    if let Some(report) = resonate_rhi_vulkan::vulkan_instance(&instance)
        .and_then(|vulkan| vulkan.validation_report())
    {
        assert_eq!(
            report.error_count(),
            0,
            "unexpected validation errors while rebuilding targets: {:?}",
            report.last_message()
        );
    }
}
