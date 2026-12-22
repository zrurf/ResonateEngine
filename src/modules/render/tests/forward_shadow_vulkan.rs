use std::collections::BTreeMap;

use resonate_math::{Mat4, Vec3};
use resonate_render::execution::{GpuResource, RenderExecutor, RenderQueues};
use resonate_render::extract::{
    MESH_INSTANCE_CAST_SHADOW, MESH_INSTANCE_VISIBLE, RenderExtractStats, RenderFramePacket,
    RenderItem, RenderLight, RenderView,
};
use resonate_render::graph::ViewportExtent;
use resonate_render::material::{MaterialInstance, MaterialShaderPair, parse_material_str};
use resonate_render::mesh::{RawMesh, RawVertex};
use resonate_render::pipeline::{
    FORWARD_SHADOW_ATLAS_WIDTH, FORWARD_SHADOW_MAP_SIZE, ForwardPath, ForwardPipeline,
    ForwardPipelineConfig, ForwardSceneRenderer,
};
use resonate_render::shader::{
    ShaderCompileError, ShaderStageKind, SlangCompileRequest, SlangCompiler,
};
use resonate_render::texture::{GpuTextureCache, RawTexture, RawTextureFormat};
use resonate_rhi::{
    AccessFlags, Barrier, BarrierFlags, BufferDesc, BufferState, BufferTextureCopy, BufferUsage,
    CommandPoolDesc, DeviceDesc, MemoryKind, PipelineStage, QueueKind, RhiError, SubresourceRange,
    TextureBarrier, TextureDesc, TextureDimension, TextureExtent, TextureFormat, TextureLayout,
    TextureOrigin, TextureState, TextureSubresourceRegion, TextureUsage,
};

const FORWARD_SHADER: &str = include_str!("../../../tools/smoke/assets/preview_forward.slang");
const SHADOW_SHADER: &str = include_str!("../../../tools/smoke/assets/preview_shadow.slang");
const BLIT_SHADER: &str = include_str!("../../../tools/smoke/assets/preview_blit.slang");
const MATERIAL_XML: &str = include_str!("../../../tools/smoke/assets/preview_forward.rmat");

#[test]
fn directional_shadow_darkens_occluded_pixels_on_vulkan() {
    let compiler = match SlangCompiler::discover() {
        Ok(compiler) => compiler,
        Err(ShaderCompileError::SlangcNotFound(_)) => {
            eprintln!("skipping shadow Vulkan test: slangc not found");
            return;
        }
        Err(error) => panic!("unexpected slangc discovery error: {error}"),
    };
    let Some(instance) = create_validation_instance() else {
        eprintln!("skipping shadow Vulkan test: no Vulkan loader");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping shadow Vulkan test: no Vulkan physical devices");
        return;
    }
    let backend_instance = resonate_rhi_vulkan::vulkan_instance(&instance).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let source_path = temp.path().join("forward.slang");
    std::fs::write(&source_path, FORWARD_SHADER).unwrap();
    let vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &source_path,
            "preview_forward",
            "vsMain",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &source_path,
            "preview_forward",
            "fsMain",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    let shaders = MaterialShaderPair::new(vertex, fragment).unwrap();
    let shadow_path = temp.path().join("shadow.slang");
    std::fs::write(&shadow_path, SHADOW_SHADER).unwrap();
    let shadow_shader = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &shadow_path,
            "preview_shadow",
            "vsShadow",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    assert_eq!(shadow_shader.layout.bindings.len(), 1);
    assert_eq!(shadow_shader.layout.push_constants[0].size, 80);
    let material =
        MaterialInstance::new(parse_material_str("preview.rmat", MATERIAL_XML).unwrap()).unwrap();

    let device = instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let pipeline = ForwardPipeline::build(
        ForwardPipelineConfig::new(TextureFormat::Rgba8Unorm, TextureFormat::D32Float)
            .with_path(ForwardPath::SinglePass)
            .with_directional_shadow(true),
    )
    .unwrap();
    let viewport = ViewportExtent {
        width: 64,
        height: 64,
    };
    let (plan, resolution) = pipeline.compile(viewport, &device.caps()).unwrap();

    let target = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 64,
            height: 64,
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
            &RawTexture::new(1, 1, RawTextureFormat::Rgba8Unorm, vec![255, 0, 255, 255]).unwrap(),
        )
        .unwrap();
    textures
        .upload(
            &device,
            queue,
            3,
            &RawTexture::new(1, 1, RawTextureFormat::Rgba8Unorm, vec![255, 255, 255, 255]).unwrap(),
        )
        .unwrap();
    let mut renderer = ForwardSceneRenderer::new(
        &device,
        shaders,
        material,
        textures,
        Vec::new(),
        pipeline.forward_pass(),
    )
    .unwrap();
    renderer.set_shadow_shader(&device, shadow_shader).unwrap();
    renderer.set_shadow_pass(pipeline.shadow_pass());
    renderer.set_scene_viewport(viewport);

    let receiver = RawMesh::new(
        vec![
            RawVertex {
                position: [-0.9, -0.9, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
            },
            RawVertex {
                position: [0.9, -0.9, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
            },
            RawVertex {
                position: [0.0, 0.9, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 1.0],
            },
        ],
        vec![0, 1, 2],
    )
    .unwrap();
    let caster = RawMesh::new(
        vec![
            RawVertex {
                position: [0.35, -0.25, 0.8],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
            },
            RawVertex {
                position: [0.55, -0.25, 0.8],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
            },
            RawVertex {
                position: [0.45, 0.25, 0.8],
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 1.0],
            },
        ],
        vec![0, 1, 2],
    )
    .unwrap();
    renderer.upload_mesh(&device, 1, &receiver).unwrap();
    renderer.upload_mesh(&device, 2, &caster).unwrap();
    renderer.set_frame_packet(RenderFramePacket {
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
            items: vec![
                RenderItem {
                    entity: 1,
                    mesh_asset_id: 1,
                    material_asset_id: 1,
                    transform: Mat4::IDENTITY,
                    bounds_center: Vec3::new(0.0, 0.0, 0.5),
                    bounds_radius: 1.5,
                    flags: MESH_INSTANCE_VISIBLE,
                },
                RenderItem {
                    entity: 2,
                    mesh_asset_id: 2,
                    material_asset_id: 1,
                    transform: Mat4::IDENTITY,
                    bounds_center: Vec3::new(0.45, 0.0, 0.8),
                    bounds_radius: 0.5,
                    flags: MESH_INSTANCE_VISIBLE | MESH_INSTANCE_CAST_SHADOW,
                },
            ],
            lights: vec![RenderLight::Directional {
                direction: Vec3::new(0.5, 0.0, 1.0),
                color: Vec3::new(1.0, 1.0, 1.0),
                intensity: 1.0,
            }],
        }],
        stats: RenderExtractStats::default(),
    });

    let shadow_resource = pipeline.shadow_map_resource().expect("shadow resource");
    let shadow_texture = renderer
        .shadow_map_texture()
        .expect("renderer shadow atlas texture");
    assert_eq!(
        device.texture_desc(shadow_texture).unwrap().width,
        FORWARD_SHADOW_ATLAS_WIDTH
    );
    assert_eq!(
        device.texture_desc(shadow_texture).unwrap().height,
        FORWARD_SHADOW_MAP_SIZE
    );
    let mut external = BTreeMap::new();
    external.insert(pipeline.present_resource(), GpuResource::Texture(target));
    external.insert(shadow_resource, GpuResource::Texture(shadow_texture));

    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(queue),
        pipeline.graph(),
        &plan,
        &resolution,
        &external,
        &mut renderer,
    )
    .unwrap();
    if let Some((fence, value)) = frame.completion_fence() {
        device.wait_fence(fence, value).unwrap();
    }
    frame.destroy(&device).unwrap();

    let readback_size = 64u64 * 64 * 4;
    let readback = device
        .create_buffer(BufferDesc {
            size: readback_size,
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
                texture: target,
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
                buffer: readback,
                buffer_offset: 0,
                bytes_per_row: 64 * 4,
                rows_per_image: 64,
                texture: TextureSubresourceRegion {
                    texture: target,
                    mip_level: 0,
                    array_layer: 0,
                    origin: TextureOrigin::ZERO,
                    extent: TextureExtent::new(64, 64, 1),
                },
            })
            .unwrap();
        transfer.end().unwrap();
    }
    device.end_command_list(list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();
    {
        let mapping = device.map_buffer(readback, 0, readback_size).unwrap();
        mapping.invalidate().unwrap();
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let offset = (y * 64 + x) * 4;
            let bytes = &mapping[offset..offset + 4];
            [bytes[0], bytes[1], bytes[2], bytes[3]]
        };
        let lit = pixel(22, 32);
        let shadowed = pixel(40, 32);
        assert_eq!(lit[3], 255, "lit receiver should be opaque: {lit:?}");
        assert_eq!(
            shadowed[3], 255,
            "shadowed receiver should be opaque: {shadowed:?}"
        );
        assert!(
            lit[0] > 180,
            "lit receiver should be bright magenta: {lit:?}"
        );
        assert!(
            shadowed[0] + 60 < lit[0],
            "occluded receiver should be visibly darker than lit receiver: lit={lit:?}, shadowed={shadowed:?}"
        );
        let row: Vec<u8> = (18..48).map(|x| pixel(x, 32)[0]).collect();
        assert!(
            row.iter().any(|&value| {
                i32::from(value) > i32::from(shadowed[0]) + 10
                    && i32::from(value) + 10 < i32::from(lit[0])
            }),
            "shadow boundary should contain filtered intermediate values: {row:?}"
        );
    }
    device.destroy_fence(fence).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_buffer(readback).unwrap();
    renderer.destroy(&device).unwrap();
    device.destroy_texture(target).unwrap();
    device.destroy_queue(queue).unwrap();
    if let Some(report) = backend_instance.validation_report() {
        assert_eq!(
            report.error_count(),
            0,
            "unexpected validation errors while drawing shadowed scene: {:?}",
            report.last_message()
        );
    }
}

#[test]
fn render_scale_present_blit_upscales_into_full_size_target_on_vulkan() {
    let compiler = match SlangCompiler::discover() {
        Ok(compiler) => compiler,
        Err(ShaderCompileError::SlangcNotFound(_)) => {
            eprintln!("skipping render scale Vulkan test: slangc not found");
            return;
        }
        Err(error) => panic!("unexpected slangc discovery error: {error}"),
    };
    let Some(instance) = create_validation_instance() else {
        eprintln!("skipping render scale Vulkan test: no Vulkan loader");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping render scale Vulkan test: no Vulkan physical devices");
        return;
    }
    let backend_instance = resonate_rhi_vulkan::vulkan_instance(&instance).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let forward_path = temp.path().join("forward.slang");
    std::fs::write(&forward_path, FORWARD_SHADER).unwrap();
    let vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &forward_path,
            "preview_forward",
            "vsMain",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &forward_path,
            "preview_forward",
            "fsMain",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    let shaders = MaterialShaderPair::new(vertex, fragment).unwrap();
    let blit_path = temp.path().join("blit.slang");
    std::fs::write(&blit_path, BLIT_SHADER).unwrap();
    let blit_vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &blit_path,
            "preview_blit",
            "vsBlit",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let blit_fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &blit_path,
            "preview_blit",
            "fsBlit",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    let shadow_path = temp.path().join("blit-shadow.slang");
    std::fs::write(&shadow_path, SHADOW_SHADER).unwrap();
    let shadow_shader = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &shadow_path,
            "preview_shadow",
            "vsShadow",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let material =
        MaterialInstance::new(parse_material_str("preview.rmat", MATERIAL_XML).unwrap()).unwrap();

    let device = instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let pipeline = ForwardPipeline::build(
        ForwardPipelineConfig::new(TextureFormat::Rgba8Unorm, TextureFormat::D32Float)
            .with_path(ForwardPath::SinglePass)
            .with_directional_shadow(true)
            .with_present_blit(true),
    )
    .unwrap();
    let viewport = ViewportExtent {
        width: 32,
        height: 32,
    };
    let (plan, resolution) = pipeline.compile(viewport, &device.caps()).unwrap();
    let target = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 64,
            height: 64,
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
            &RawTexture::new(1, 1, RawTextureFormat::Rgba8Unorm, vec![255, 255, 255, 255]).unwrap(),
        )
        .unwrap();
    let mut renderer = ForwardSceneRenderer::new(
        &device,
        shaders,
        material,
        textures,
        Vec::new(),
        pipeline.forward_pass(),
    )
    .unwrap();
    renderer
        .set_present_blit_shader(&device, blit_vertex, blit_fragment)
        .unwrap();
    renderer.set_present_blit_pass(pipeline.present_blit_pass());
    let scene_color = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 32,
            height: 32,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    renderer
        .set_present_blit_target(&device, Some(scene_color))
        .unwrap();
    renderer.set_shadow_shader(&device, shadow_shader).unwrap();
    renderer.set_shadow_pass(pipeline.shadow_pass());
    renderer.set_scene_viewport(viewport);

    let triangle = RawMesh::new(
        vec![
            RawVertex {
                position: [-0.9, -0.9, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
            },
            RawVertex {
                position: [0.9, -0.9, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
            },
            RawVertex {
                position: [0.0, 0.9, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 1.0],
            },
        ],
        vec![0, 1, 2],
    )
    .unwrap();
    renderer.upload_mesh(&device, 1, &triangle).unwrap();
    renderer.set_frame_packet(RenderFramePacket {
        frame_number: 1,
        time_seconds: 0.0,
        delta_seconds: 0.016,
        reset_history: false,
        views: vec![RenderView {
            view_id: 0,
            view_proj: Mat4::IDENTITY,
            world_position: Vec3::ZERO,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            layer_mask: u32::MAX,
            items: vec![RenderItem {
                entity: 1,
                mesh_asset_id: 1,
                material_asset_id: 1,
                transform: Mat4::IDENTITY,
                bounds_center: Vec3::new(0.0, 0.0, 0.5),
                bounds_radius: 1.5,
                flags: MESH_INSTANCE_VISIBLE,
            }],
            lights: Vec::new(),
        }],
        stats: RenderExtractStats::default(),
    });
    let mut external = BTreeMap::new();
    external.insert(pipeline.present_resource(), GpuResource::Texture(target));
    external.insert(
        pipeline.scene_color_resource().unwrap(),
        GpuResource::Texture(scene_color),
    );
    external.insert(
        pipeline.shadow_map_resource().unwrap(),
        GpuResource::Texture(renderer.shadow_map_texture().unwrap()),
    );
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(queue),
        pipeline.graph(),
        &plan,
        &resolution,
        &external,
        &mut renderer,
    )
    .unwrap();
    if let Some((fence, value)) = frame.completion_fence() {
        device.wait_fence(fence, value).unwrap();
    }
    frame.destroy(&device).unwrap();

    let readback_size = 64u64 * 64 * 4;
    let readback = device
        .create_buffer(BufferDesc {
            size: readback_size,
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
                texture: target,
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
                buffer: readback,
                buffer_offset: 0,
                bytes_per_row: 64 * 4,
                rows_per_image: 64,
                texture: TextureSubresourceRegion {
                    texture: target,
                    mip_level: 0,
                    array_layer: 0,
                    origin: TextureOrigin::ZERO,
                    extent: TextureExtent::new(64, 64, 1),
                },
            })
            .unwrap();
        transfer.end().unwrap();
    }
    device.end_command_list(list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();
    {
        let mapping = device.map_buffer(readback, 0, readback_size).unwrap();
        mapping.invalidate().unwrap();
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let offset = (y * 64 + x) * 4;
            let bytes = &mapping[offset..offset + 4];
            [bytes[0], bytes[1], bytes[2], bytes[3]]
        };
        let top_left = pixel(8, 8);
        let center = pixel(32, 32);
        let bottom_left = pixel(8, 56);
        assert_eq!(
            center[3], 255,
            "upscaled scene should be opaque: {center:?}"
        );
        assert!(
            top_left[0] > 160 && top_left[0] > top_left[2] + 40,
            "top-left of rendered triangle should be warm colored after upscale: {top_left:?}"
        );
        assert!(
            center[0] > 120 && center[0] > center[2] + 20,
            "center should contain the upscaled triangle: {center:?}"
        );
        assert!(
            bottom_left[0] < 32 && bottom_left[1] < 32 && bottom_left[2] < 32,
            "bottom-left outside the triangle should remain clear color: {bottom_left:?}"
        );
    }
    device.destroy_fence(fence).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_buffer(readback).unwrap();
    renderer.destroy(&device).unwrap();
    device.destroy_texture(scene_color).unwrap();
    device.destroy_texture(target).unwrap();
    device.destroy_queue(queue).unwrap();
    if let Some(report) = backend_instance.validation_report() {
        assert_eq!(
            report.error_count(),
            0,
            "unexpected validation errors while upscaling with present blit: {:?}",
            report.last_message()
        );
    }
}

fn create_validation_instance() -> Option<resonate_rhi::Instance> {
    match resonate_rhi_vulkan::create_instance_with_validation(true) {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}
