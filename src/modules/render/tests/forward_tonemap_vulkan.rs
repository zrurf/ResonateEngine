use std::collections::BTreeMap;

use resonate_math::{Mat4, Vec3};
use resonate_render::execution::{GpuResource, RenderExecutor, RenderQueues};
use resonate_render::extract::{
    RenderExtractStats, RenderFramePacket, RenderItem, RenderLight, RenderView,
};
use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, ExecutionPlan, GraphCompileOptions, PassDesc, PassKind,
    RenderGraph, ResolutionPlan, ResourceAccess, ResourceDesc, ResourceId, ResourceKind,
    ResourceLifetime, ResourceSize, ResourceState, SizeExpr, ViewportExtent,
};
use resonate_render::material::{
    MaterialInstance, MaterialShaderPair, MaterialValue, parse_material_str,
};
use resonate_render::mesh::{RawMesh, RawVertex};
use resonate_render::pipeline::{
    ColorPipeline, ForwardPath, ForwardPipeline, ForwardPipelineConfig, ForwardSceneRenderer,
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

/// The tonemap pass must compress HDR scene color without hard clipping, so
/// 0.05 / 0.18 / 1.0 / 4.0 inputs stay ordered and strictly below 1.0.
#[test]
fn tonemap_pass_compresses_hdr_scene_color() {
    let Some(mut harness) = TonemapHarness::new() else {
        return;
    };
    let inputs = [
        [0.18, 0.18, 0.18],
        [1.0, 1.0, 1.0],
        [4.0, 4.0, 4.0],
        [0.05, 0.05, 0.05],
    ];
    let ldr = harness.render(&inputs, 1.0);
    assert_eq!(ldr.len(), inputs.len());
    for (index, value) in ldr.iter().enumerate() {
        assert!(
            (0.0..=1.0).contains(value),
            "tonemapped value at {index} must stay in [0, 1], got {value}"
        );
    }
    assert!(
        ldr[0] > ldr[3],
        "0.18 input must be brighter than 0.05 input: {ldr:?}"
    );
    assert!(
        ldr[1] > ldr[0],
        "1.0 input must be brighter than 0.18: {ldr:?}"
    );
    assert!(
        ldr[2] > ldr[1],
        "4.0 input must stay brighter than 1.0 after compression: {ldr:?}"
    );
    assert!(
        ldr[2] < 1.0,
        "4.0 input must be compressed below 1.0 instead of clamped: {ldr:?}"
    );
    assert!(
        ldr[1] < 1.0,
        "1.0 input must be compressed slightly below 1.0: {ldr:?}"
    );
    harness.finish();
}

/// Exposure scales the HDR signal before the curve, so the output luminance is
/// strictly increasing with exposure.
#[test]
fn tonemap_exposure_scales_pre_curve_luminance() {
    let Some(mut harness) = TonemapHarness::new() else {
        return;
    };
    let inputs = [[0.5, 0.5, 0.5]];
    let dim = harness.render(&inputs, 0.5);
    let bright = harness.render(&inputs, 1.0);
    let brightest = harness.render(&inputs, 2.0);
    assert!(
        dim[0] < bright[0] && bright[0] < brightest[0],
        "exposure must scale output monotonically: {dim:?} {bright:?} {brightest:?}"
    );
    harness.finish();
}

/// End-to-end HDR topology: the forward pass writes half-float scene color
/// above 1.0, the tonemap pass resolves it at render resolution, and the
/// present blit upscales into the full-resolution swapchain target.
#[test]
fn forward_hdr_tonemap_present_blit_upsamples_scene_color() {
    let Some((instance, device, compiler)) = create_device() else {
        return;
    };
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let scene_shaders = compile_scene_shaders(&compiler);
    let (tonemap_vertex, tonemap_fragment) = compile_tonemap_shaders(&compiler);
    let (blit_vertex, blit_fragment) = compile_blit_shaders(&compiler);
    let shadow_shader = compile_shadow_shader(&compiler);
    let material = baseline_material();

    let config = ForwardPipelineConfig::new(TextureFormat::Rgba8UnormSrgb, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_directional_shadow(true)
        .with_present_blit(true)
        .with_hdr_tonemap(true);
    let pipeline = ForwardPipeline::build(config).unwrap();
    let present_resource = pipeline.present_resource();
    let hdr_resource = pipeline
        .hdr_scene_color_resource()
        .expect("HDR variant must expose half-float scene color");
    let ldr_resource = pipeline
        .scene_color_resource()
        .expect("HDR variant with present blit must expose an LDR resolve target");
    let tonemap_pass = pipeline
        .tonemap_pass()
        .expect("HDR variant must include the tonemap pass");
    let blit_pass = pipeline
        .present_blit_pass()
        .expect("present blit pass must exist");

    let render_extent = ViewportExtent {
        width: 32,
        height: 32,
    };
    let present_extent = 64u32;
    let (plan, resolution) = pipeline.compile(render_extent, &device.caps()).unwrap();
    assert_eq!(
        resolution.resource_format(hdr_resource),
        Some(TextureFormat::Rgba16Float)
    );
    assert_eq!(
        resolution.resource_format(ldr_resource),
        Some(TextureFormat::Rgba8UnormSrgb)
    );
    match resolution.resource_size(hdr_resource) {
        Some(ResourceSize::TextureExtent(extent)) => {
            assert_eq!((extent.width, extent.height), (32, 32));
        }
        other => panic!("unexpected HDR scene-color size: {other:?}"),
    }

    let present_target = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: present_extent,
            height: present_extent,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
            memory: MemoryKind::DeviceLocal,
            initial_state: TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            ),
        })
        .unwrap();
    let hdr_target = create_target(
        &device,
        render_extent,
        TextureFormat::Rgba16Float,
        TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_SRC,
    );
    let ldr_target = create_target(
        &device,
        render_extent,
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
        .set_present_blit_shader(&device, blit_vertex, blit_fragment)
        .unwrap();
    renderer.set_present_blit_pass(Some(blit_pass));
    renderer
        .set_present_blit_target(&device, Some(ldr_target))
        .unwrap();
    renderer.upload_mesh(&device, 1, &left_half_quad()).unwrap();
    renderer.set_frame_packet(scene_packet());
    renderer.set_scene_viewport(render_extent);

    let mut external = BTreeMap::new();
    external.insert(present_resource, GpuResource::Texture(present_target));
    external.insert(hdr_resource, GpuResource::Texture(hdr_target));
    external.insert(ldr_resource, GpuResource::Texture(ldr_target));
    let shadow_resource = pipeline
        .shadow_map_resource()
        .expect("directional shadow pass must expose the shadow atlas");
    let shadow_atlas = renderer
        .shadow_map_texture()
        .expect("the scene renderer must provide the shadow atlas");
    external.insert(shadow_resource, GpuResource::Texture(shadow_atlas));

    let run = |renderer: &mut ForwardSceneRenderer, exposure: f32| {
        renderer.set_tonemap_exposure(exposure);
        let frame = RenderExecutor::execute(
            &device,
            RenderQueues::new(queue),
            pipeline.graph(),
            &plan,
            &resolution,
            &external,
            renderer,
        )
        .unwrap();
        if let Some((fence, value)) = frame.completion_fence() {
            device.wait_fence(fence, value).unwrap();
        }
        frame.destroy(&device).unwrap();
    };

    run(&mut renderer, 1.0);
    let hdr_row = read_texture(
        &device,
        queue,
        hdr_target,
        32,
        32,
        8,
        TextureState::new(
            PipelineStage::FRAGMENT_SHADER,
            AccessFlags::SHADER_SAMPLED_READ,
            TextureLayout::ShaderReadOnlyOptimal,
        ),
    );
    let hdr_center = pixel_rgba_f16(&hdr_row, 32, 8, 8, 16);
    assert!(
        hdr_center[0] > 1.0,
        "HDR scene color must keep values above 1.0 before tonemapping: {hdr_center:?}"
    );
    let present = read_present(&device, queue, present_target, present_extent);
    let left = pixel_rgba_u8(&present, present_extent, 4, 16, 32);
    let right = pixel_rgba_u8(&present, present_extent, 4, 48, 32);
    let left_linear: Vec<f32> = left[..3].iter().map(|v| srgb8_to_linear(*v)).collect();
    assert!(
        left_linear[0] > 0.8 && left_linear[0] < 0.995,
        "tonemapped highlight must be compressed below 1.0, got {left:?} ({left_linear:?})"
    );
    assert!(
        left_linear[0] > left_linear[1] && left_linear[1] > left_linear[2],
        "material base color ordering must survive tonemapping: {left:?}"
    );
    assert!(
        u32::from(right[0]) + u32::from(right[1]) + u32::from(right[2]) < 12,
        "the right half must stay at the scene clear color after upsampling: {right:?}"
    );

    run(&mut renderer, 0.5);
    let dim = pixel_rgba_u8(
        &read_present(&device, queue, present_target, present_extent),
        present_extent,
        4,
        16,
        32,
    );
    run(&mut renderer, 2.0);
    let bright = pixel_rgba_u8(
        &read_present(&device, queue, present_target, present_extent),
        present_extent,
        4,
        16,
        32,
    );
    assert!(
        dim[0] < left[0] && left[0] < bright[0],
        "exposure must change present brightness monotonically: {dim:?} {left:?} {bright:?}"
    );

    renderer.destroy(&device).unwrap();
    device.destroy_texture(hdr_target).unwrap();
    device.destroy_texture(ldr_target).unwrap();
    device.destroy_texture(present_target).unwrap();
    device.destroy_queue(queue).unwrap();
    assert_validation_clean(&instance);
}

/// Dynamic resolution changes only the internal render extent: the swapchain
/// target keeps its size, the extent-scaled targets and the resolution plan are
/// rebuilt, and the presented image stays correctly oriented.
#[test]
fn hdr_tonemap_present_blit_rebuilds_targets_for_dynamic_scale() {
    let Some((instance, device, compiler)) = create_device() else {
        return;
    };
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let scene_shaders = compile_scene_shaders(&compiler);
    let (tonemap_vertex, tonemap_fragment) = compile_tonemap_shaders(&compiler);
    let (blit_vertex, blit_fragment) = compile_blit_shaders(&compiler);
    let shadow_shader = compile_shadow_shader(&compiler);
    let material = baseline_material();

    let config = ForwardPipelineConfig::new(TextureFormat::Rgba8UnormSrgb, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_directional_shadow(true)
        .with_present_blit(true)
        .with_hdr_tonemap(true);
    let pipeline = ForwardPipeline::build(config).unwrap();
    let present_resource = pipeline.present_resource();
    let hdr_resource = pipeline.hdr_scene_color_resource().unwrap();
    let ldr_resource = pipeline.scene_color_resource().unwrap();
    let tonemap_pass = pipeline.tonemap_pass().unwrap();
    let blit_pass = pipeline.present_blit_pass().unwrap();
    let present_extent = 64u32;

    let present_target = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: present_extent,
            height: present_extent,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8UnormSrgb,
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
        .set_present_blit_shader(&device, blit_vertex, blit_fragment)
        .unwrap();
    renderer.set_present_blit_pass(Some(blit_pass));
    renderer.upload_mesh(&device, 1, &left_half_quad()).unwrap();
    renderer.set_frame_packet(scene_packet());

    let shadow_resource = pipeline.shadow_map_resource().unwrap();
    let shadow_atlas = renderer.shadow_map_texture().unwrap();
    let mut targets: Option<(TextureHandle, TextureHandle, u32)> = None;
    let mut render_at_scale = |renderer: &mut ForwardSceneRenderer, extent: u32| -> [u8; 4] {
        let hdr_target = create_target(
            &device,
            ViewportExtent {
                width: extent,
                height: extent,
            },
            TextureFormat::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_SRC,
        );
        let ldr_target = create_target(
            &device,
            ViewportExtent {
                width: extent,
                height: extent,
            },
            TextureFormat::Rgba8UnormSrgb,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_SRC,
        );
        renderer
            .set_tonemap_source(&device, Some(hdr_target))
            .unwrap();
        renderer
            .set_present_blit_target(&device, Some(ldr_target))
            .unwrap();
        let (plan, resolution) = pipeline
            .compile(
                ViewportExtent {
                    width: extent,
                    height: extent,
                },
                &device.caps(),
            )
            .unwrap();
        match resolution.resource_size(hdr_resource) {
            Some(ResourceSize::TextureExtent(size)) => {
                assert_eq!((size.width, size.height), (extent, extent));
            }
            other => panic!("unexpected HDR scene-color size: {other:?}"),
        }
        renderer.set_scene_viewport(ViewportExtent {
            width: extent,
            height: extent,
        });
        let mut external = BTreeMap::new();
        external.insert(present_resource, GpuResource::Texture(present_target));
        external.insert(hdr_resource, GpuResource::Texture(hdr_target));
        external.insert(ldr_resource, GpuResource::Texture(ldr_target));
        external.insert(shadow_resource, GpuResource::Texture(shadow_atlas));
        let frame = RenderExecutor::execute(
            &device,
            RenderQueues::new(queue),
            pipeline.graph(),
            &plan,
            &resolution,
            &external,
            renderer,
        )
        .unwrap();
        if let Some((fence, value)) = frame.completion_fence() {
            device.wait_fence(fence, value).unwrap();
        }
        frame.destroy(&device).unwrap();
        let present = read_present(&device, queue, present_target, present_extent);
        let left = pixel_rgba_u8(&present, present_extent, 4, 8, 32);
        let right = pixel_rgba_u8(&present, present_extent, 4, 56, 32);
        assert!(
            left[0] > right[0],
            "the rendered half must stay on the left at render extent {extent}: {left:?} {right:?}"
        );
        assert!(
            u32::from(right[0]) + u32::from(right[1]) + u32::from(right[2]) < 12,
            "the empty half must stay dark at render extent {extent}: {right:?}"
        );
        if let Some((old_hdr, old_ldr, _)) = targets.replace((hdr_target, ldr_target, extent)) {
            device.destroy_texture(old_hdr).unwrap();
            device.destroy_texture(old_ldr).unwrap();
        }
        left
    };

    let full = render_at_scale(&mut renderer, 64);
    let half = render_at_scale(&mut renderer, 32);
    assert!(
        i32::from(full[0]) - i32::from(half[0]) < 24,
        "the scaled chain must keep the rendered brightness: {full:?} {half:?}"
    );

    renderer.destroy(&device).unwrap();
    if let Some((hdr_target, ldr_target, _)) = targets {
        device.destroy_texture(hdr_target).unwrap();
        device.destroy_texture(ldr_target).unwrap();
    }
    device.destroy_texture(present_target).unwrap();
    device.destroy_queue(queue).unwrap();
    assert_validation_clean(&instance);
}

/// Reusable HDR -> tonemap harness running the real `ForwardSceneRenderer`
/// tonemap recorder against uploaded half-float scene color.
struct TonemapHarness {
    instance: Instance,
    device: Device,
    queue: QueueHandle,
    renderer: ForwardSceneRenderer,
    graph: RenderGraph,
    plan: ExecutionPlan,
    resolution: ResolutionPlan,
    ldr: TextureHandle,
    hdr: TextureHandle,
    ldr_resource: ResourceId,
    hdr_resource: ResourceId,
    width: u32,
    uploaded: bool,
}

impl TonemapHarness {
    fn new() -> Option<Self> {
        let (instance, device, compiler) = create_device()?;
        let queue = device.create_queue(QueueKind::Graphics).unwrap();
        let scene_shaders = compile_scene_shaders(&compiler);
        let (tonemap_vertex, tonemap_fragment) = compile_tonemap_shaders(&compiler);
        let material = baseline_material();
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

        let width = 4u32;
        let mut graph = RenderGraph::new();
        let hdr_resource = graph
            .create_resource(
                ResourceDesc::new(
                    "test.hdr",
                    ResourceKind::Texture2D,
                    ResourceLifetime::External,
                )
                .with_size(SizeExpr::FixedExtent {
                    width,
                    height: 1,
                    depth: 1,
                })
                .with_formats([TextureFormat::Rgba16Float])
                .with_initial_state(ResourceState::CopyTarget),
            )
            .unwrap();
        let ldr_resource = graph
            .create_resource(
                ResourceDesc::new(
                    "test.ldr",
                    ResourceKind::Texture2D,
                    ResourceLifetime::External,
                )
                .with_size(SizeExpr::FixedExtent {
                    width,
                    height: 1,
                    depth: 1,
                })
                .with_formats([TextureFormat::Rgba8Unorm]),
            )
            .unwrap();
        let tonemap_pass = graph
            .add_pass(
                PassDesc::new("forward.tonemap", PassKind::Graphics)
                    .read_with(hdr_resource, ResourceAccess::SampledRead)
                    .write_with(
                        ldr_resource,
                        ResourceAccess::ColorAttachmentWrite {
                            load: AttachmentLoadOp::Clear,
                            store: AttachmentStoreOp::Store,
                        },
                    )
                    .never_merge()
                    .side_effect(),
            )
            .unwrap();
        let plan = graph
            .compile_with_options(GraphCompileOptions::from_device_caps(&device.caps()))
            .unwrap();
        let resolution = graph
            .resolve_with_caps(ViewportExtent { width, height: 1 }, &device.caps())
            .unwrap();

        let hdr = device
            .create_texture(TextureDesc {
                dimension: TextureDimension::D2,
                width,
                height: 1,
                depth_or_layers: 1,
                mip_levels: 1,
                sample_count: 1,
                format: TextureFormat::Rgba16Float,
                usage: TextureUsage::COLOR_ATTACHMENT
                    | TextureUsage::SAMPLED
                    | TextureUsage::COPY_DST,
                memory: MemoryKind::DeviceLocal,
                initial_state: TextureState::new(
                    PipelineStage::NONE,
                    AccessFlags::NONE,
                    TextureLayout::Undefined,
                ),
            })
            .unwrap();
        let ldr = device
            .create_texture(TextureDesc {
                dimension: TextureDimension::D2,
                width,
                height: 1,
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

        let mut renderer = ForwardSceneRenderer::new(
            &device,
            queue,
            scene_shaders,
            material,
            textures,
            Vec::new(),
            tonemap_pass,
        )
        .unwrap();
        renderer
            .set_tonemap_shader(&device, tonemap_vertex, tonemap_fragment)
            .unwrap();
        renderer.set_tonemap_pass(Some(tonemap_pass));
        renderer.set_tonemap_source(&device, Some(hdr)).unwrap();

        Some(Self {
            instance,
            device,
            queue,
            renderer,
            graph,
            plan,
            resolution,
            ldr,
            hdr,
            ldr_resource,
            hdr_resource,
            width,
            uploaded: false,
        })
    }

    /// Upload `inputs` as one row of half-float scene color, run the tonemap
    /// pass and return the decoded 8-bit luminance per input texel.
    fn render(&mut self, inputs: &[[f32; 3]], exposure: f32) -> Vec<f32> {
        let previous = if self.uploaded {
            TextureState::new(
                PipelineStage::FRAGMENT_SHADER,
                AccessFlags::SHADER_SAMPLED_READ,
                TextureLayout::ShaderReadOnlyOptimal,
            )
        } else {
            TextureState::new(
                PipelineStage::NONE,
                AccessFlags::NONE,
                TextureLayout::Undefined,
            )
        };
        upload_hdr_row(
            &self.device,
            self.queue,
            self.hdr,
            inputs,
            self.width,
            previous,
        );
        self.uploaded = true;
        self.renderer.set_tonemap_exposure(exposure);
        let mut external = BTreeMap::new();
        external.insert(self.hdr_resource, GpuResource::Texture(self.hdr));
        external.insert(self.ldr_resource, GpuResource::Texture(self.ldr));
        let frame = RenderExecutor::execute(
            &self.device,
            RenderQueues::new(self.queue),
            &self.graph,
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
        let row = read_texture(
            &self.device,
            self.queue,
            self.ldr,
            self.width,
            1,
            4,
            TextureState::new(
                PipelineStage::RENDER_TARGET,
                AccessFlags::COLOR_ATTACHMENT_WRITE,
                TextureLayout::ColorAttachmentOptimal,
            ),
        );
        (0..inputs.len())
            .map(|index| {
                let offset = index * 4;
                (row[offset] as f32 + row[offset + 1] as f32 + row[offset + 2] as f32)
                    / (3.0 * 255.0)
            })
            .collect()
    }

    fn finish(self) {
        let Self {
            instance,
            device,
            queue,
            renderer,
            ldr,
            hdr,
            ..
        } = self;
        renderer.destroy(&device).unwrap();
        device.destroy_texture(ldr).unwrap();
        device.destroy_texture(hdr).unwrap();
        device.destroy_queue(queue).unwrap();
        assert_validation_clean(&instance);
    }
}

fn compile_scene_shaders(compiler: &SlangCompiler) -> MaterialShaderPair {
    compile_scene_shaders_for(compiler, "fsMain")
}

/// Compile the forward pair with a selectable fragment entry point so tests can
/// exercise the inline LDR variant from the same source file.
fn compile_scene_shaders_for(compiler: &SlangCompiler, fragment_entry: &str) -> MaterialShaderPair {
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
            fragment_entry,
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    MaterialShaderPair::new(vertex, fragment).unwrap()
}

fn compile_tonemap_shaders(compiler: &SlangCompiler) -> (CookedShader, CookedShader) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("tonemap.slang");
    std::fs::write(&path, TONEMAP_SHADER_SOURCE).unwrap();
    let vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            "tonemap",
            "vsTonemap",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            "tonemap",
            "fsTonemap",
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

fn compile_blit_shaders(compiler: &SlangCompiler) -> (CookedShader, CookedShader) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("blit.slang");
    std::fs::write(&path, BLIT_SHADER_SOURCE).unwrap();
    let vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            "blit",
            "vsBlit",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &path,
            "blit",
            "fsBlit",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    (vertex, fragment)
}

fn create_device() -> Option<(Instance, Device, SlangCompiler)> {
    let instance = match resonate_rhi_vulkan::create_instance_with_validation(true) {
        Ok(instance) => instance,
        Err(RhiError::BackendUnavailable(_)) => {
            eprintln!("skipping tonemap Vulkan test: no Vulkan loader");
            return None;
        }
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping tonemap Vulkan test: no Vulkan physical devices");
        return None;
    }
    let compiler = match SlangCompiler::discover() {
        Ok(compiler) => compiler,
        Err(ShaderCompileError::SlangcNotFound(_)) => {
            eprintln!("skipping tonemap Vulkan test: slangc not found");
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
            "unexpected validation errors in the tonemap chain: {:?}",
            report.last_message()
        );
    }
}

fn create_target(
    device: &Device,
    extent: ViewportExtent,
    format: TextureFormat,
    usage: TextureUsage,
) -> TextureHandle {
    device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: extent.width,
            height: extent.height,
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

/// Scene packet with a single quad covering the left half of the view and a
/// bright directional light so HDR scene color exceeds 1.0.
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

fn upload_hdr_row(
    device: &Device,
    queue: QueueHandle,
    texture: TextureHandle,
    inputs: &[[f32; 3]],
    width: u32,
    previous: TextureState,
) {
    let mut bytes = vec![0u8; width as usize * 8];
    for (index, color) in inputs.iter().enumerate() {
        let base = index * 8;
        for (channel, value) in color.iter().enumerate() {
            bytes[base + channel * 2..base + channel * 2 + 2]
                .copy_from_slice(&f32_to_f16_bits(*value).to_le_bytes());
        }
        bytes[base + 6..base + 8].copy_from_slice(&f32_to_f16_bits(1.0).to_le_bytes());
    }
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
        mapping.copy_from_slice(&bytes);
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
                sync_before: previous.stage,
                sync_after: PipelineStage::TRANSFER,
                access_before: previous.access,
                access_after: AccessFlags::TRANSFER_WRITE,
                layout_before: previous.layout,
                layout_after: TextureLayout::TransferDstOptimal,
                flags: BarrierFlags::NONE,
            })])
            .unwrap();
        transfer
            .copy_buffer_to_texture(BufferTextureCopy {
                buffer,
                buffer_offset: 0,
                bytes_per_row: width * 8,
                rows_per_image: 1,
                texture: TextureSubresourceRegion {
                    texture,
                    mip_level: 0,
                    array_layer: 0,
                    origin: TextureOrigin::ZERO,
                    extent: TextureExtent::new(width, 1, 1),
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

fn read_present(
    device: &Device,
    queue: QueueHandle,
    texture: TextureHandle,
    extent: u32,
) -> Vec<u8> {
    read_texture(
        device,
        queue,
        texture,
        extent,
        extent,
        4,
        TextureState::new(
            PipelineStage::ALL_COMMANDS,
            AccessFlags::NONE,
            TextureLayout::PresentSrc,
        ),
    )
}

fn read_texture(
    device: &Device,
    queue: QueueHandle,
    texture: TextureHandle,
    width: u32,
    height: u32,
    bytes_per_pixel: u32,
    previous: TextureState,
) -> Vec<u8> {
    let bytes_per_row = width * bytes_per_pixel;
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

fn pixel_rgba_f16(data: &[u8], width: u32, bytes_per_pixel: u32, x: u32, y: u32) -> [f32; 4] {
    let offset = ((y * width + x) * bytes_per_pixel) as usize;
    let read = |index: usize| {
        let base = offset + index * 2;
        f16_bits_to_f32(u16::from_le_bytes([data[base], data[base + 1]]))
    };
    [read(0), read(1), read(2), read(3)]
}

fn srgb8_to_linear(value: u8) -> f32 {
    let encoded = value as f32 / 255.0;
    if encoded <= 0.04045 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}

fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32;
    let mantissa = bits & 0x7f_ffff;
    if exponent == 0xff {
        return sign | 0x7c00 | (u16::from(mantissa != 0) * 0x200);
    }
    let exp = exponent - 127 + 15;
    if exp >= 0x1f {
        return sign | 0x7c00;
    }
    if exp <= 0 {
        if exp < -10 {
            return sign;
        }
        let mantissa = (mantissa | 0x80_0000) >> (1 - exp);
        return sign | ((mantissa >> 13) as u16);
    }
    sign | ((exp as u16) << 10) | ((mantissa >> 13) as u16)
}

fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exponent = ((bits >> 10) & 0x1f) as i32;
    let mantissa = (bits & 0x3ff) as u32;
    let out = if exponent == 0 {
        if mantissa == 0 {
            sign
        } else {
            let mut shift = 0i32;
            let mut value = mantissa;
            while value & 0x400 == 0 {
                value <<= 1;
                shift += 1;
            }
            let value = value & 0x3ff;
            sign | (((127 - 15 - shift) as u32) << 23) | (value << 13)
        }
    } else if exponent == 0x1f {
        sign | 0x7f80_0000 | (mantissa << 13)
    } else {
        sign | (((exponent - 15 + 127) as u32) << 23) | (mantissa << 13)
    };
    f32::from_bits(out)
}

/// Inline LDR tone mapping must land on the same mid-tone values as the HDR
/// resolve pass; a second tonemap or a second sRGB encode would darken it.
#[test]
fn ldr_tonemapped_forward_matches_hdr_midtone_and_clips_only_in_direct_mode() {
    let Some((instance, device, compiler)) = create_device() else {
        return;
    };
    let queue = device.create_queue(QueueKind::Graphics).unwrap();
    let hdr = render_pipeline_pixel(&device, queue, &compiler, ColorPipeline::Hdr, 1.0);
    let ldr = render_pipeline_pixel(&device, queue, &compiler, ColorPipeline::LdrTonemapped, 1.0);
    let direct = render_pipeline_pixel(&device, queue, &compiler, ColorPipeline::LdrDirect, 1.0);
    for channel in 0..3 {
        let difference = i32::from(hdr[channel]) - i32::from(ldr[channel]);
        assert!(
            difference.abs() <= 3,
            "channel {channel}: HDR {hdr:?} and inline LDR {ldr:?} must agree within dither + rounding"
        );
    }
    assert!(
        ldr[0] > 0,
        "inline LDR output must keep the lit surface visible: {ldr:?}"
    );
    assert_eq!(
        direct[0], 255,
        "direct LDR path clips the HDR highlight instead of tone mapping: {direct:?}"
    );
    assert!(
        direct[0] > ldr[0],
        "direct LDR output must be brighter than the compressed highlight: {direct:?} vs {ldr:?}"
    );
    device.destroy_queue(queue).unwrap();
    assert_validation_clean(&instance);
}

/// Render one offscreen frame through `color_pipeline` and return the present
/// pixel covering the lit half of the preview quad.
fn render_pipeline_pixel(
    device: &Device,
    queue: QueueHandle,
    compiler: &SlangCompiler,
    color_pipeline: ColorPipeline,
    exposure: f32,
) -> [u8; 4] {
    let render_extent = ViewportExtent {
        width: 32,
        height: 32,
    };
    let present_extent = 32u32;
    let config = ForwardPipelineConfig::new(TextureFormat::Rgba8UnormSrgb, TextureFormat::D32Float)
        .with_path(ForwardPath::DepthPrepass)
        .with_directional_shadow(true)
        .with_present_blit(true)
        .with_color_pipeline(color_pipeline);
    let pipeline = ForwardPipeline::build(config).unwrap();
    let (plan, resolution) = pipeline.compile(render_extent, &device.caps()).unwrap();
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
    let scene_shaders = match color_pipeline {
        ColorPipeline::LdrTonemapped => compile_scene_shaders_for(compiler, "fsMainLdr"),
        _ => compile_scene_shaders(compiler),
    };
    let shadow_shader = compile_shadow_shader(compiler);
    let (blit_vertex, blit_fragment) = compile_blit_shaders(compiler);
    let mut renderer = ForwardSceneRenderer::new(
        device,
        queue,
        scene_shaders,
        material,
        textures,
        Vec::new(),
        pipeline.forward_pass(),
    )
    .unwrap();
    renderer.set_depth_prepass_pass(pipeline.depth_prepass_pass());
    renderer.set_shadow_shader(device, shadow_shader).unwrap();
    renderer.set_shadow_pass(pipeline.shadow_pass());
    renderer
        .set_present_blit_shader(device, blit_vertex, blit_fragment)
        .unwrap();
    renderer.set_present_blit_pass(pipeline.present_blit_pass());
    renderer.set_scene_exposure(exposure);
    renderer.upload_mesh(device, 1, &left_half_quad()).unwrap();
    renderer.set_frame_packet(scene_packet());
    renderer.set_scene_viewport(render_extent);

    let present_target = create_target(
        device,
        ViewportExtent {
            width: present_extent,
            height: present_extent,
        },
        TextureFormat::Rgba8UnormSrgb,
        TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_SRC,
    );
    let scene_color_resource = pipeline
        .scene_color_resource()
        .expect("present blit requires the LDR intermediate");
    let scene_color_target = create_target(
        device,
        render_extent,
        TextureFormat::Rgba8UnormSrgb,
        TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_SRC,
    );
    renderer
        .set_present_blit_target(device, Some(scene_color_target))
        .unwrap();
    let mut external = BTreeMap::new();
    external.insert(
        pipeline.present_resource(),
        GpuResource::Texture(present_target),
    );
    external.insert(
        scene_color_resource,
        GpuResource::Texture(scene_color_target),
    );
    let shadow_resource = pipeline
        .shadow_map_resource()
        .expect("directional shadow must expose the shadow atlas");
    external.insert(
        shadow_resource,
        GpuResource::Texture(renderer.shadow_map_texture().unwrap()),
    );
    let hdr_target = pipeline.hdr_scene_color_resource().map(|_| {
        create_target(
            device,
            render_extent,
            TextureFormat::Rgba16Float,
            TextureUsage::COLOR_ATTACHMENT | TextureUsage::SAMPLED | TextureUsage::COPY_SRC,
        )
    });
    if let (Some(hdr_resource), Some(hdr_target)) =
        (pipeline.hdr_scene_color_resource(), hdr_target)
    {
        let (tonemap_vertex, tonemap_fragment) = compile_tonemap_shaders(compiler);
        renderer
            .set_tonemap_shader(device, tonemap_vertex, tonemap_fragment)
            .unwrap();
        renderer.set_tonemap_pass(pipeline.tonemap_pass());
        renderer
            .set_tonemap_source(device, Some(hdr_target))
            .unwrap();
        renderer.set_tonemap_exposure(exposure);
        external.insert(hdr_resource, GpuResource::Texture(hdr_target));
    }

    let frame = RenderExecutor::execute(
        device,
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
    frame.destroy(device).unwrap();
    let row = read_present(device, queue, present_target, present_extent);
    let pixel = pixel_rgba_u8(&row, present_extent, 4, 8, 16);

    renderer.destroy(device).unwrap();
    device.destroy_texture(scene_color_target).unwrap();
    device.destroy_texture(present_target).unwrap();
    if let Some(hdr_target) = hdr_target {
        device.destroy_texture(hdr_target).unwrap();
    }
    pixel
}
