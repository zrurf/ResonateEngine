use std::collections::BTreeMap;

use resonate_math::{Mat4, Vec3};
use resonate_render::execution::{GpuResource, RenderExecutor, RenderQueues};
use resonate_render::extract::{
    RenderExtractStats, RenderFramePacket, RenderItem, RenderLight, RenderView,
};
use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, GraphCompileOptions, PassDesc, PassKind, RenderGraph,
    ResourceAccess, ResourceDesc, ResourceKind, ResourceLifetime, ResourceState, SizeExpr,
    ViewportExtent,
};
use resonate_render::material::{
    MaterialInstance, MaterialShaderPair, MaterialValue, parse_material_str,
};
use resonate_render::mesh::{RawMesh, RawVertex};
use resonate_render::pipeline::ForwardSceneRenderer;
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

const SHADER_SOURCE: &str = include_str!("../../../../assets/engine/shaders/forward.slang");
const CLUSTER_SHADER_SOURCE: &str =
    include_str!("../../../../assets/engine/shaders/cluster_build.slang");
const SHADOW_SHADER_SOURCE: &str = include_str!("../../../../assets/engine/shaders/shadow.slang");
const VISIBILITY_CULL_SHADER_SOURCE: &str =
    include_str!("../../../../assets/engine/shaders/visibility_cull.slang");
const MATERIAL_XML: &str = include_str!("../../../../assets/engine/materials/forward.rmat");

#[test]
fn forward_scene_renderer_draws_raw_mesh_on_vulkan() {
    for depth_prepass in [false, true] {
        for (gpu_cluster_build, gpu_visibility_cull) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            run_forward_scene_vulkan_case(depth_prepass, gpu_cluster_build, gpu_visibility_cull);
        }
    }
}

fn run_forward_scene_vulkan_case(
    depth_prepass: bool,
    gpu_cluster_build: bool,
    gpu_visibility_cull: bool,
) {
    let compiler = match SlangCompiler::discover() {
        Ok(compiler) => compiler,
        Err(ShaderCompileError::SlangcNotFound(_)) => {
            eprintln!("skipping forward scene Vulkan test: slangc not found");
            return;
        }
        Err(error) => panic!("unexpected slangc discovery error: {error}"),
    };
    let Some(instance) = create_validation_instance() else {
        eprintln!("skipping forward scene Vulkan test: no Vulkan loader");
        return;
    };
    if instance.adapters().is_empty() {
        eprintln!("skipping forward scene Vulkan test: no Vulkan physical devices");
        return;
    }
    let backend_instance = resonate_rhi_vulkan::vulkan_instance(&instance).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let source_path = temp.path().join("forward.slang");
    std::fs::write(&source_path, SHADER_SOURCE).unwrap();
    let vertex = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &source_path,
            "forward",
            "vsMain",
            ShaderStageKind::Vertex,
        ))
        .unwrap();
    let fragment = compiler
        .compile_vulkan_spirv(&SlangCompileRequest::new(
            &source_path,
            "forward",
            "fsMain",
            ShaderStageKind::Fragment,
        ))
        .unwrap();
    let shaders = MaterialShaderPair::new(vertex, fragment).unwrap();
    let shadow_shader = {
        let shadow_path = temp.path().join("shadow.slang");
        std::fs::write(&shadow_path, SHADOW_SHADER_SOURCE).unwrap();
        let shadow = compiler
            .compile_vulkan_spirv(&SlangCompileRequest::new(
                &shadow_path,
                "shadow",
                "vsShadow",
                ShaderStageKind::Vertex,
            ))
            .unwrap();
        assert_eq!(shadow.layout.bindings.len(), 1);
        assert_eq!(shadow.layout.push_constants[0].size, 80);
        shadow
    };
    let cluster_shader = if gpu_cluster_build {
        let cluster_path = temp.path().join("cluster_build.slang");
        std::fs::write(&cluster_path, CLUSTER_SHADER_SOURCE).unwrap();
        let cluster = compiler
            .compile_vulkan_spirv(&SlangCompileRequest::new(
                &cluster_path,
                "cluster_build",
                "csBuildClusters",
                ShaderStageKind::Compute,
            ))
            .unwrap();
        assert_eq!(cluster.workgroup_size, Some([64, 1, 1]));
        assert_eq!(cluster.layout.bindings.len(), 3);
        assert_eq!(cluster.layout.push_constants.len(), 1);
        assert_eq!(cluster.layout.push_constants[0].size, 112);
        Some(cluster)
    } else {
        None
    };
    let cull_shader = if gpu_visibility_cull {
        let cull_path = temp.path().join("visibility_cull.slang");
        std::fs::write(&cull_path, VISIBILITY_CULL_SHADER_SOURCE).unwrap();
        let cull = compiler
            .compile_vulkan_spirv(&SlangCompileRequest::new(
                &cull_path,
                "visibility_cull",
                "csCullInstances",
                ShaderStageKind::Compute,
            ))
            .unwrap();
        assert_eq!(cull.workgroup_size, Some([64, 1, 1]));
        assert_eq!(cull.layout.bindings.len(), 2);
        assert_eq!(cull.layout.push_constants.len(), 1);
        assert_eq!(cull.layout.push_constants[0].size, 80);
        Some(cull)
    } else {
        None
    };
    let material = baseline_material("preview.rmat");

    let device = instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap();
    let queue = device.create_queue(QueueKind::Graphics).unwrap();

    let mut graph = RenderGraph::new();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "test.color",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 64,
                height: 64,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_initial_state(ResourceState::Undefined),
        )
        .unwrap();
    let depth = graph
        .create_resource(
            ResourceDesc::new(
                "test.depth",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([TextureFormat::D32Float]),
        )
        .unwrap();
    let visibility_cull_pass = if gpu_visibility_cull {
        Some(
            graph
                .add_pass(
                    PassDesc::new("forward.visibility-cull", PassKind::Compute)
                        .never_merge()
                        .side_effect(),
                )
                .unwrap(),
        )
    } else {
        None
    };
    let shadow_map = graph
        .create_resource(
            ResourceDesc::new(
                "forward.shadow-map",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: resonate_render::pipeline::FORWARD_SHADOW_ATLAS_WIDTH,
                height: resonate_render::pipeline::FORWARD_SHADOW_MAP_SIZE,
                depth: 1,
            })
            .with_formats([TextureFormat::D32Float]),
        )
        .unwrap();
    let cluster_build_pass = if gpu_cluster_build {
        Some(
            graph
                .add_pass(
                    PassDesc::new("forward.cluster-build", PassKind::Compute)
                        .never_merge()
                        .side_effect(),
                )
                .unwrap(),
        )
    } else {
        None
    };
    let shadow_pass = graph
        .add_pass(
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
        )
        .unwrap();
    let depth_prepass_pass = if depth_prepass {
        Some(
            graph
                .add_pass(
                    PassDesc::new("test.depth-prepass", PassKind::Graphics)
                        .write_with(
                            depth,
                            ResourceAccess::DepthStencilAttachmentWrite {
                                load: AttachmentLoadOp::Clear,
                                store: AttachmentStoreOp::Store,
                            },
                        )
                        .never_merge()
                        .side_effect(),
                )
                .unwrap(),
        )
    } else {
        None
    };
    let forward_pass = graph
        .add_pass(
            PassDesc::new("forward.color", PassKind::Graphics)
                .write_with(
                    color,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .write_with(
                    depth,
                    ResourceAccess::DepthStencilAttachmentWrite {
                        load: if depth_prepass {
                            AttachmentLoadOp::Load
                        } else {
                            AttachmentLoadOp::Clear
                        },
                        store: AttachmentStoreOp::DontCare,
                    },
                )
                .read_with(shadow_map, ResourceAccess::SampledRead)
                .never_merge()
                .side_effect(),
        )
        .unwrap();
    let plan = graph
        .compile_with_options(GraphCompileOptions::from_device_caps(&device.caps()))
        .unwrap();
    let resolution = graph
        .resolve_with_caps(
            ViewportExtent {
                width: 64,
                height: 64,
            },
            &device.caps(),
        )
        .unwrap();
    let forward_pos = plan
        .passes()
        .iter()
        .position(|pass| *pass == forward_pass)
        .expect("forward pass must be in the execution plan");
    if let Some(cluster_pass) = cluster_build_pass {
        let cluster_pos = plan
            .passes()
            .iter()
            .position(|pass| *pass == cluster_pass)
            .expect("cluster build pass must be in the execution plan");
        assert!(
            cluster_pos < forward_pos,
            "cluster build compute pass must run before forward graphics"
        );
    }
    if let Some(cull_pass) = visibility_cull_pass {
        let cull_pos = plan
            .passes()
            .iter()
            .position(|pass| *pass == cull_pass)
            .expect("visibility cull pass must be in the execution plan");
        assert!(
            cull_pos < forward_pos,
            "visibility cull compute pass must run before forward graphics"
        );
        if let Some(cluster_pass) = cluster_build_pass {
            let cluster_pos = plan
                .passes()
                .iter()
                .position(|pass| *pass == cluster_pass)
                .unwrap();
            assert!(
                cull_pos < cluster_pos,
                "visibility cull pass must run before cluster build"
            );
        }
    }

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
    let mut external = BTreeMap::new();
    external.insert(color, GpuResource::Texture(target));

    let mesh = RawMesh::new(
        vec![
            RawVertex {
                position: [-0.6, -0.6, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [0.6, -0.6, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [0.0, 0.6, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
        ],
        vec![0, 1, 2],
    )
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
        queue,
        shaders,
        material,
        textures,
        Vec::new(),
        forward_pass,
    )
    .unwrap();
    let mut secondary = baseline_material("secondary.rmat");
    secondary
        .set_override("baseColor", MaterialValue::Color([0.05, 0.85, 0.10, 1.0]))
        .unwrap();
    secondary
        .set_override("albedo", MaterialValue::Resource("texture:3".to_string()))
        .unwrap();
    renderer.set_material(&device, 2, secondary).unwrap();
    assert_eq!(renderer.material_count(), 2);
    renderer.set_depth_prepass_pass(depth_prepass_pass);
    renderer.set_shadow_shader(&device, shadow_shader).unwrap();
    renderer.set_shadow_pass(Some(shadow_pass));
    renderer.set_scene_viewport(ViewportExtent {
        width: 64,
        height: 64,
    });
    if let Some(cluster_shader) = cluster_shader {
        renderer
            .set_cluster_compute_shader(&device, cluster_shader)
            .unwrap();
        renderer.set_cluster_build_pass(cluster_build_pass);
    }
    if let Some(cull_shader) = cull_shader {
        renderer
            .set_visibility_cull_shader(&device, cull_shader)
            .unwrap();
        renderer.set_visibility_cull_pass(visibility_cull_pass);
    }
    assert_eq!(
        renderer.texture_count(),
        5,
        "two uploaded textures plus the three neutral material placeholders"
    );
    assert_eq!(
        renderer.sampler_count(),
        2,
        "nearest albedo sampler and shared linear PBR sampler"
    );
    renderer.upload_mesh(&device, 1, &mesh).unwrap();
    let secondary_mesh = RawMesh::new(
        vec![
            RawVertex {
                position: [-0.95, -0.5, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [-0.70, -0.5, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [-0.825, 0.5, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
        ],
        vec![0, 1, 2],
    )
    .unwrap();
    renderer.upload_mesh(&device, 2, &secondary_mesh).unwrap();
    let occluder_mesh = RawMesh::new(
        vec![
            RawVertex {
                position: [-0.9, -0.9, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [0.9, -0.9, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [1.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
            RawVertex {
                position: [0.0, 0.9, 0.5],
                normal: [0.0, 0.0, 1.0],
                uv: [0.5, 1.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
            },
        ],
        vec![0, 1, 2],
    )
    .unwrap();
    renderer.upload_mesh(&device, 3, &occluder_mesh).unwrap();
    assert_eq!(renderer.mesh_count(), 3);
    assert!(renderer.contains_mesh(1));
    let mut items = vec![
        RenderItem {
            entity: 1,
            mesh_asset_id: 1,
            material_asset_id: 1,
            transform: Mat4::IDENTITY,
            bounds_center: Vec3::ZERO,
            bounds_radius: 1.0,
            flags: 0,
            previous_transform: resonate_math::Mat4::IDENTITY,
        },
        RenderItem {
            entity: 2,
            mesh_asset_id: 2,
            material_asset_id: 2,
            transform: Mat4::IDENTITY,
            bounds_center: Vec3::new(-0.825, 0.0, 0.5),
            bounds_radius: 0.5,
            flags: 0,
            previous_transform: resonate_math::Mat4::IDENTITY,
        },
    ];
    // A second instance of the secondary mesh/material with a distinct
    // transform proves per-item firstInstance indexing inside one material
    // batch; its batch has two commands but still submits one draw call.
    let translated_secondary = Mat4::from_trs(
        Vec3::new(1.55, -0.15, 0.0),
        resonate_math::Quat::IDENTITY,
        Vec3::new(1.0, 1.0, 1.0),
    )
    .unwrap();
    items.push(RenderItem {
        entity: 4,
        mesh_asset_id: 2,
        material_asset_id: 2,
        transform: translated_secondary,
        bounds_center: Vec3::new(0.725, -0.15, 0.5),
        bounds_radius: 0.5,
        flags: 0,
        previous_transform: translated_secondary,
    });
    if gpu_visibility_cull {
        // Geometry covers the screen center, but its bounding sphere lies far
        // outside the view frustum. If GPU culling fails to zero instanceCount,
        // this green triangle overwrites the magenta primary triangle.
        items.push(RenderItem {
            entity: 3,
            mesh_asset_id: 3,
            material_asset_id: 2,
            transform: Mat4::IDENTITY,
            bounds_center: Vec3::new(100.0, 100.0, 0.0),
            bounds_radius: 1.0,
            flags: 0,
            previous_transform: resonate_math::Mat4::IDENTITY,
        });
    }
    let uploaded_instances = items.len();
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
            items,
            shadow_casters: Vec::new(),
            lights: vec![RenderLight::Point {
                position: Vec3::new(0.0, 0.0, 1.0),
                radius: 2.0,
                color: Vec3::new(0.0, 0.0, 1.0),
                intensity: 2.0,
            }],
            previous_view_proj: Mat4::IDENTITY,
            jitter_pixels: [0.0, 0.0],
            previous_jitter_pixels: [0.0, 0.0],
        }],
        stats: RenderExtractStats::default(),
    });

    external.insert(
        shadow_map,
        GpuResource::Texture(renderer.shadow_map_texture().unwrap()),
    );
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
    let submission = renderer.submission_stats();
    assert_eq!(
        submission.scene_batches, 2,
        "two materials must collapse into two batches regardless of instance count"
    );
    assert_eq!(submission.forward_draw_calls, 2);
    assert_eq!(submission.material_binds, 2);
    assert_eq!(
        submission.depth_prepass_draw_calls,
        u32::from(depth_prepass)
    );
    assert_eq!(
        submission.scene_draw_calls,
        2 + u32::from(depth_prepass),
        "forward batches plus the single depth-prepass batch"
    );
    assert_eq!(submission.instances_uploaded, uploaded_instances);
    assert_eq!(
        submission.scene_instance_capacity,
        resonate_render::pipeline::FORWARD_DEFAULT_SCENE_INSTANCE_CAPACITY
    );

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
                sync_before: PipelineStage::RENDER_TARGET,
                sync_after: PipelineStage::TRANSFER,
                access_before: AccessFlags::COLOR_ATTACHMENT_WRITE,
                access_after: AccessFlags::TRANSFER_READ,
                layout_before: TextureLayout::ColorAttachmentOptimal,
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
        let center = ((32 * 64 + 32) * 4) as usize;
        let pixel = &mapping[center..center + 4];
        assert_eq!(pixel[3], 255, "center pixel should be opaque: {pixel:?}");
        assert!(
            pixel[0] > 40,
            "textured triangle should have bright red from magenta albedo: {pixel:?}"
        );
        assert!(
            pixel[1] < 40,
            "magenta albedo should suppress green: {pixel:?}"
        );
        assert!(
            pixel[2] > 40,
            "clustered point light should add blue to the magenta albedo: {pixel:?}"
        );
        let corner = &mapping[0..4];
        assert!(
            u32::from(corner[0]) + u32::from(corner[1]) + u32::from(corner[2]) < 30,
            "upper-left corner should stay clear color: {corner:?}"
        );
        let secondary = ((32 * 64 + 6) * 4) as usize;
        let secondary_pixel = &mapping[secondary..secondary + 4];
        assert!(
            secondary_pixel[1] > 40,
            "secondary material should render green: {secondary_pixel:?}"
        );
        assert!(
            secondary_pixel[1] > secondary_pixel[0].saturating_add(30),
            "secondary material should switch material bindings: {secondary_pixel:?}"
        );
        let translated = ((32 * 64 + 55) * 4) as usize;
        let translated_pixel = &mapping[translated..translated + 4];
        assert!(
            translated_pixel[1] > 40,
            "translated secondary instance should render green: {translated_pixel:?}"
        );
        assert!(
            translated_pixel[1] > translated_pixel[0].saturating_add(30),
            "second material group instance should share its material binding: {translated_pixel:?}"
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
            "unexpected validation errors while drawing forward scene: {:?}",
            report.last_message()
        );
    }
}

/// `forward.rmat` is the textured preview material (ORM channels and sample
/// texture asset IDs). These tests upload their own textures under asset ID 2,
/// so pin the untextured baseline: dielectric scalars, no channel selectors
/// and the uploaded texture as albedo.
fn baseline_material(name: &str) -> MaterialInstance {
    let mut material =
        MaterialInstance::new(parse_material_str(name, MATERIAL_XML).unwrap()).unwrap();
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

fn create_validation_instance() -> Option<resonate_rhi::Instance> {
    match resonate_rhi_vulkan::create_instance_with_validation(true) {
        Ok(instance) => Some(instance),
        Err(RhiError::BackendUnavailable(_)) => None,
        Err(error) => panic!("unexpected Vulkan instance error: {error}"),
    }
}
