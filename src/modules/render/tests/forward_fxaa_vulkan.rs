use std::collections::BTreeMap;

use resonate_math::{Mat4, Vec3};
use resonate_render::execution::{GpuResource, RenderExecutor, RenderQueues};
use resonate_render::extract::{
    RenderExtractStats, RenderFramePacket, RenderItem, RenderLight, RenderView,
};
use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, PassDesc, PassKind, RenderGraph, ResourceAccess,
    ResourceDesc, ResourceKind, ResourceLifetime, ResourceState, SizeExpr, ViewportExtent,
};
use resonate_render::material::{
    MaterialInstance, MaterialShaderPair, MaterialValue, parse_material_str,
};
use resonate_render::mesh::{RawMesh, RawVertex};
use resonate_render::pipeline::{
    ForwardPath, ForwardPipeline, ForwardPipelineConfig, ForwardSceneRenderer,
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
const TONEMAP_SHADER_SOURCE: &str = include_str!("../../../../assets/engine/shaders/tonemap.slang");
const FXAA_SHADER_SOURCE: &str = include_str!("../../../../assets/engine/shaders/fxaa.slang");
const BLIT_SHADER_SOURCE: &str = include_str!("../../../../assets/engine/shaders/blit.slang");
const SHADOW_SHADER_SOURCE: &str = include_str!("../../../../assets/engine/shaders/shadow.slang");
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

const EDGE_SIZE: u32 = 8;

/// FXAA smooths a diagonal luma edge into intermediate values while flat
/// regions and the plain copy stay untouched.
#[test]
fn fxaa_blends_diagonal_edge_and_preserves_flat_regions() {
    let Some((instance, device, compiler)) = create_device() else {
        return;
    };
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let scene_shaders = compile_scene_shaders(&compiler);
    let (blit_vertex, blit_fragment) = compile_blit_shaders(&compiler);
    let (fxaa_vertex, fxaa_fragment) = compile_fxaa_shaders(&compiler);
    let material = baseline_material();

    let mut graph = RenderGraph::new();
    let source_resource = graph
        .create_resource(
            ResourceDesc::new(
                "test.source",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: EDGE_SIZE,
                height: EDGE_SIZE,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_initial_state(ResourceState::CopyTarget),
        )
        .unwrap();
    let copy_resource = graph
        .create_resource(
            ResourceDesc::new(
                "test.copy",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: EDGE_SIZE,
                height: EDGE_SIZE,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    let fxaa_resource = graph
        .create_resource(
            ResourceDesc::new(
                "test.fxaa",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: EDGE_SIZE,
                height: EDGE_SIZE,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    let color_write = |load: AttachmentLoadOp| ResourceAccess::ColorAttachmentWrite {
        load,
        store: AttachmentStoreOp::Store,
    };
    let copy_pass = graph
        .add_pass(
            PassDesc::new("test.copy-pass", PassKind::Graphics)
                .read_with(source_resource, ResourceAccess::SampledRead)
                .write_with(copy_resource, color_write(AttachmentLoadOp::Clear))
                .never_merge()
                .side_effect(),
        )
        .unwrap();
    let fxaa_pass = graph
        .add_pass(
            PassDesc::new("forward.fxaa", PassKind::Graphics)
                .read_with(source_resource, ResourceAccess::SampledRead)
                .write_with(fxaa_resource, color_write(AttachmentLoadOp::Clear))
                .never_merge()
                .side_effect(),
        )
        .unwrap();
    let viewport = ViewportExtent {
        width: EDGE_SIZE,
        height: EDGE_SIZE,
    };
    let plan = graph.compile().unwrap();
    let resolution = graph.resolve(viewport).unwrap();

    let source = create_texture(
        &device,
        EDGE_SIZE,
        EDGE_SIZE,
        TextureFormat::Rgba8Unorm,
        TextureUsage::SAMPLED | TextureUsage::COPY_DST,
    );
    let copy_target = create_texture(
        &device,
        EDGE_SIZE,
        EDGE_SIZE,
        TextureFormat::Rgba8Unorm,
        TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_SRC,
    );
    let fxaa_target = create_texture(
        &device,
        EDGE_SIZE,
        EDGE_SIZE,
        TextureFormat::Rgba8Unorm,
        TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
    );
    upload_rgba8_rows(&device, queue, source, &diagonal_edge());
    let mut textures = GpuTextureCache::new();
    textures
        .upload(
            &device,
            queue,
            2,
            &RawTexture::new(1, 1, RawTextureFormat::Rgba8Unorm, vec![255, 255, 255, 255]).unwrap(),
        )
        .unwrap();
    // The renderer dispatches its "forward" slot only when no post pass claims
    // the pass id; this harness has no scene pass, so the FXAA pass owns it.
    let mut renderer = ForwardSceneRenderer::new(
        &device,
        queue,
        scene_shaders,
        material,
        textures,
        Vec::new(),
        fxaa_pass,
    )
    .unwrap();
    renderer
        .set_present_blit_shader(&device, blit_vertex, blit_fragment)
        .unwrap();
    renderer.set_present_blit_pass(Some(copy_pass));
    // The present blit samples the scene color; both passes here read the
    // uploaded source and write their own target.
    renderer
        .set_present_blit_target(&device, Some(source))
        .unwrap();
    renderer
        .set_fxaa_shader(&device, fxaa_vertex, fxaa_fragment)
        .unwrap();
    renderer.set_fxaa_pass(Some(fxaa_pass));
    renderer.set_fxaa_source(&device, Some(source)).unwrap();

    let mut external = BTreeMap::new();
    external.insert(source_resource, GpuResource::Texture(source));
    external.insert(copy_resource, GpuResource::Texture(copy_target));
    external.insert(fxaa_resource, GpuResource::Texture(fxaa_target));
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(queue),
        &graph,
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

    let previous = TextureState::new(
        PipelineStage::RENDER_TARGET,
        AccessFlags::COLOR_ATTACHMENT_WRITE,
        TextureLayout::ColorAttachmentOptimal,
    );
    let copied = read_u8_texture(&device, queue, copy_target, EDGE_SIZE, EDGE_SIZE, previous);
    let filtered = read_u8_texture(&device, queue, fxaa_target, EDGE_SIZE, EDGE_SIZE, previous);
    let value_at = |data: &[u8], x: u32, y: u32| data[((y * EDGE_SIZE + x) * 4) as usize];
    let mut blended = 0;
    for y in 0..EDGE_SIZE {
        for x in 0..EDGE_SIZE {
            let sampled = value_at(&copied, x, y);
            assert!(
                sampled == 0 || sampled == 255,
                "the plain copy must keep the hard edge at ({x}, {y}), got {sampled}"
            );
            let value = value_at(&filtered, x, y);
            if value > 16 && value < 239 {
                blended += 1;
            }
            let uniform = (-1i32..=1).all(|offset_y| {
                (-1i32..=1).all(|offset_x| {
                    let near_x = (x as i32 + offset_x).clamp(0, EDGE_SIZE as i32 - 1) as u32;
                    let near_y = (y as i32 + offset_y).clamp(0, EDGE_SIZE as i32 - 1) as u32;
                    value_at(&copied, near_x, near_y) == sampled
                })
            });
            if uniform {
                assert_eq!(
                    value, sampled,
                    "flat neighborhood around ({x}, {y}) must keep its color"
                );
            }
        }
    }
    assert!(
        blended > 0,
        "FXAA must produce intermediate values along the diagonal edge"
    );

    renderer.destroy(&device).unwrap();
    device.destroy_texture(source).unwrap();
    device.destroy_texture(copy_target).unwrap();
    device.destroy_texture(fxaa_target).unwrap();
    device.destroy_queue(queue).unwrap();
    assert_validation_clean(&instance);
}

/// End-to-end HDR chain: half-float scene color, tonemap to LDR, FXAA at render
/// resolution and a present blit upscale when the render scale is below 1.0.
#[test]
fn hdr_tonemap_fxaa_present_blit_upsamples_antialiased_color() {
    let Some((instance, device, compiler)) = create_device() else {
        return;
    };
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let scene_shaders = compile_scene_shaders(&compiler);
    let (tonemap_vertex, tonemap_fragment) = compile_tonemap_shaders(&compiler);
    let (fxaa_vertex, fxaa_fragment) = compile_fxaa_shaders(&compiler);
    let (blit_vertex, blit_fragment) = compile_blit_shaders(&compiler);
    let shadow_shader = compile_shadow_shader(&compiler);
    let material = baseline_material();

    let config = ForwardPipelineConfig::new(TextureFormat::Rgba8UnormSrgb, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_directional_shadow(true)
        .with_present_blit(true)
        .with_hdr_tonemap(true)
        .with_fxaa(true);
    let pipeline = ForwardPipeline::build(config).unwrap();
    let present_resource = pipeline.present_resource();
    let hdr_resource = pipeline
        .hdr_scene_color_resource()
        .expect("HDR variant must expose half-float scene color");
    let ldr_resource = pipeline
        .scene_color_resource()
        .expect("HDR variant must expose the tone-mapped LDR target");
    let fxaa_resource = pipeline
        .fxaa_color_resource()
        .expect("FXAA with present blit must expose its antialiased target");
    let tonemap_pass = pipeline.tonemap_pass().unwrap();
    let fxaa_pass = pipeline.fxaa_pass().unwrap();
    let blit_pass = pipeline.present_blit_pass().unwrap();

    let render_extent = ViewportExtent {
        width: 32,
        height: 32,
    };
    let present_extent = 64u32;
    let (plan, resolution) = pipeline.compile(render_extent, &device.caps()).unwrap();
    assert_eq!(
        resolution.resource_format(fxaa_resource),
        Some(TextureFormat::Rgba8UnormSrgb)
    );

    let present_target = create_texture(
        &device,
        present_extent,
        present_extent,
        TextureFormat::Rgba8UnormSrgb,
        TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
    );
    let hdr_target = create_texture(
        &device,
        render_extent.width,
        render_extent.height,
        TextureFormat::Rgba16Float,
        TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_SRC,
    );
    let ldr_target = create_texture(
        &device,
        render_extent.width,
        render_extent.height,
        TextureFormat::Rgba8UnormSrgb,
        TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_SRC,
    );
    let fxaa_target = create_texture(
        &device,
        render_extent.width,
        render_extent.height,
        TextureFormat::Rgba8UnormSrgb,
        TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_SRC,
    );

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
        queue,
        scene_shaders,
        material,
        textures,
        Vec::new(),
        pipeline.forward_pass(),
    )
    .unwrap();
    renderer.set_depth_prepass_pass(pipeline.depth_prepass_pass());
    renderer.set_shadow_shader(&device, shadow_shader).unwrap();
    renderer.set_shadow_pass(pipeline.shadow_pass());
    renderer
        .set_tonemap_shader(&device, tonemap_vertex, tonemap_fragment)
        .unwrap();
    renderer.set_tonemap_pass(Some(tonemap_pass));
    renderer
        .set_tonemap_source(&device, Some(hdr_target))
        .unwrap();
    renderer
        .set_fxaa_shader(&device, fxaa_vertex, fxaa_fragment)
        .unwrap();
    renderer.set_fxaa_pass(Some(fxaa_pass));
    renderer.set_fxaa_source(&device, Some(ldr_target)).unwrap();
    renderer
        .set_present_blit_shader(&device, blit_vertex, blit_fragment)
        .unwrap();
    renderer.set_present_blit_pass(Some(blit_pass));
    renderer
        .set_present_blit_target(&device, Some(fxaa_target))
        .unwrap();
    renderer.upload_mesh(&device, 1, &left_half_quad()).unwrap();
    renderer.set_frame_packet(scene_packet());
    renderer.set_scene_viewport(render_extent);

    let mut external = BTreeMap::new();
    external.insert(present_resource, GpuResource::Texture(present_target));
    external.insert(hdr_resource, GpuResource::Texture(hdr_target));
    external.insert(ldr_resource, GpuResource::Texture(ldr_target));
    external.insert(fxaa_resource, GpuResource::Texture(fxaa_target));
    let shadow_resource = pipeline
        .shadow_map_resource()
        .expect("directional shadow pass must expose the shadow atlas");
    let shadow_atlas = renderer
        .shadow_map_texture()
        .expect("the scene renderer must provide the shadow atlas");
    external.insert(shadow_resource, GpuResource::Texture(shadow_atlas));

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

    let present = read_u8_texture(
        &device,
        queue,
        present_target,
        present_extent,
        present_extent,
        TextureState::new(
            PipelineStage::ALL_COMMANDS,
            AccessFlags::NONE,
            TextureLayout::PresentSrc,
        ),
    );
    let left = pixel_rgba_u8(&present, present_extent, 4, 16, 32);
    let right = pixel_rgba_u8(&present, present_extent, 4, 56, 32);
    let left_linear: Vec<f32> = left[..3].iter().map(|v| srgb8_to_linear(*v)).collect();
    assert!(
        left_linear[0] > 0.5 && left_linear[0] < 0.995,
        "tonemapped highlight must stay compressed below 1.0 after FXAA: {left:?} ({left_linear:?})"
    );
    assert!(
        left_linear[0] > left_linear[1] && left_linear[1] > left_linear[2],
        "material base color ordering must survive the FXAA chain: {left:?}"
    );
    assert!(
        u32::from(right[0]) + u32::from(right[1]) + u32::from(right[2]) < 12,
        "the right half must stay at the scene clear color: {right:?}"
    );

    renderer.destroy(&device).unwrap();
    device.destroy_texture(hdr_target).unwrap();
    device.destroy_texture(ldr_target).unwrap();
    device.destroy_texture(fxaa_target).unwrap();
    device.destroy_texture(present_target).unwrap();
    device.destroy_queue(queue).unwrap();
    assert_validation_clean(&instance);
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

fn compile_tonemap_shaders(compiler: &SlangCompiler) -> (CookedShader, CookedShader) {
    compile_pair(
        compiler,
        TONEMAP_SHADER_SOURCE,
        "tonemap.slang",
        "tonemap",
        "vsTonemap",
        "fsTonemap",
    )
}

fn compile_fxaa_shaders(compiler: &SlangCompiler) -> (CookedShader, CookedShader) {
    compile_pair(
        compiler,
        FXAA_SHADER_SOURCE,
        "fxaa.slang",
        "fxaa",
        "vsFxaa",
        "fsFxaa",
    )
}

fn compile_blit_shaders(compiler: &SlangCompiler) -> (CookedShader, CookedShader) {
    compile_pair(
        compiler,
        BLIT_SHADER_SOURCE,
        "blit.slang",
        "blit",
        "vsBlit",
        "fsBlit",
    )
}

fn compile_pair(
    compiler: &SlangCompiler,
    source: &str,
    file_name: &str,
    module: &str,
    vertex_entry: &str,
    fragment_entry: &str,
) -> (CookedShader, CookedShader) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(file_name);
    std::fs::write(&path, source).unwrap();
    let vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            module,
            vertex_entry,
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            module,
            fragment_entry,
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    (vertex, fragment)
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

fn create_device() -> Option<(Instance, Device, SlangCompiler)> {
    let instance = match resonate_rhi_vulkan::create_instance_with_validation(true) {
        Ok(instance) => instance,
        Err(RhiError::BackendUnavailable(_)) => {
            eprintln!("skipping FXAA Vulkan test: no Vulkan loader");
            return None;
        }
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping FXAA Vulkan test: no Vulkan physical devices");
        return None;
    }
    let compiler = match SlangCompiler::discover() {
        Ok(compiler) => compiler,
        Err(ShaderCompileError::SlangcNotFound(_)) => {
            eprintln!("skipping FXAA Vulkan test: slangc not found");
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
    Some((instance, device, compiler))
}

fn assert_validation_clean(instance: &Instance) {
    if let Some(vulkan) = resonate_rhi_vulkan::vulkan_instance(instance)
        && let Some(report) = vulkan.validation_report()
    {
        assert_eq!(
            report.error_count(),
            0,
            "unexpected validation errors in the FXAA chain: {:?}",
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

/// Half black / half white stepped diagonal used to exercise the luma edge
/// detector.
fn diagonal_edge() -> Vec<u8> {
    let mut bytes = vec![0u8; (EDGE_SIZE * EDGE_SIZE * 4) as usize];
    for y in 0..EDGE_SIZE {
        for x in 0..EDGE_SIZE {
            let value = if x + y >= EDGE_SIZE - 1 { 255 } else { 0 };
            let offset = ((y * EDGE_SIZE + x) * 4) as usize;
            bytes[offset] = value;
            bytes[offset + 1] = value;
            bytes[offset + 2] = value;
            bytes[offset + 3] = 255;
        }
    }
    bytes
}

fn scene_packet() -> RenderFramePacket {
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
                bounds_radius: 1.0,
                flags: 0,
            }],
            shadow_casters: Vec::new(),
            lights: vec![RenderLight::Directional {
                direction: Vec3::new(0.0, 0.0, 1.0),
                color: Vec3::new(1.0, 1.0, 1.0),
                intensity: 6.0,
            }],
            previous_view_proj: Mat4::IDENTITY,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
        }],
        stats: RenderExtractStats::default(),
    }
}

fn left_half_quad() -> RawMesh {
    RawMesh::new(
        vec![
            RawVertex {
                position: [-1.0, -1.0, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [0.0, -1.0, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [0.0, 1.0, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [-1.0, 1.0, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
        ],
        vec![0, 1, 2, 0, 2, 3],
    )
    .unwrap()
}

fn upload_rgba8_rows(device: &Device, queue: QueueHandle, texture: TextureHandle, bytes: &[u8]) {
    let buffer = device
        .create_buffer(BufferDesc {
            size: bytes.len() as u64,
            usage: BufferUsage::COPY_SRC,
            memory: MemoryKind::Upload,
            initial_state: BufferState::new(PipelineStage::NONE, AccessFlags::NONE),
        })
        .unwrap();
    {
        let mut mapping = device.map_buffer(buffer, 0, bytes.len() as u64).unwrap();
        mapping.copy_from_slice(bytes);
        mapping.flush().unwrap();
    }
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
                sync_before: PipelineStage::NONE,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::NONE,
                access_after: AccessFlags::TRANSFER_WRITE,
                layout_before: TextureLayout::Undefined,
                layout_after: TextureLayout::TransferDstOptimal,
                flags: BarrierFlags::NONE,
            })])
            .unwrap();
        transfer
            .copy_buffer_to_texture(BufferTextureCopy {
                buffer,
                buffer_offset: 0,
                bytes_per_row: EDGE_SIZE * 4,
                rows_per_image: EDGE_SIZE,
                texture: TextureSubresourceRegion {
                    texture,
                    mip_level: 0,
                    array_layer: 0,
                    origin: TextureOrigin::ZERO,
                    extent: TextureExtent::new(EDGE_SIZE, EDGE_SIZE, 1),
                },
            })
            .unwrap();
        transfer.end().unwrap();
    }
    device.end_command_list(list).unwrap();
    let fence = device.create_fence().unwrap();
    device.submit(queue, &[list], Some(fence)).unwrap();
    device.wait_fence(fence, 1).unwrap();
    device.destroy_fence(fence).unwrap();
    device.destroy_command_list(list).unwrap();
    device.destroy_command_pool(pool).unwrap();
    device.destroy_buffer(buffer).unwrap();
}

fn read_u8_texture(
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

fn pixel_rgba_u8(data: &[u8], width: u32, bytes_per_pixel: u32, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * width + x) * bytes_per_pixel) as usize;
    [
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ]
}

fn srgb8_to_linear(value: u8) -> f32 {
    let encoded = value as f32 / 255.0;
    if encoded <= 0.04045 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}
