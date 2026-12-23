use std::collections::BTreeMap;

use resonate_render::execution::{
    CommandSlotPool, ComputeRecordContext, GpuResource, PassRecorder, RenderExecutionError,
    RenderExecutor, RenderFrameCache, RenderPassRecordContext, RenderQueues, RenderTiming,
    TransferRecordContext, texture_state_for,
};
use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, GraphCompileOptions, PassDesc, PassId, PassKind,
    QueueKind as GraphQueueKind, QueuePreference, RenderGraph, ResourceAccess, ResourceDesc,
    ResourceId, ResourceKind, ResourceLifetime, ResourceState, SizeExpr, ViewportExtent,
};
use resonate_rhi::{
    CommandListState, Device, DeviceDesc, Instance, MemoryKind, QueryPoolDesc, QueryType,
    QueueKind, TextureDesc, TextureDimension, TextureFormat, TextureUsage,
};

fn make_device() -> Device {
    let instance = Instance::new(Default::default()).unwrap();
    instance
        .create_device(
            0,
            DeviceDesc {
                enable_validation: true,
            },
        )
        .unwrap()
}

fn build_graph() -> (
    RenderGraph,
    ResourceId,
    ResourceId,
    ResourceId,
    ResourceId,
    PassId,
    PassId,
) {
    let mut graph = RenderGraph::new();
    let scene = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([TextureFormat::Rgba16Float]),
        )
        .unwrap();
    let depth = graph
        .create_resource(
            ResourceDesc::new(
                "scene.depth",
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
    let storage = graph
        .create_resource(
            ResourceDesc::new(
                "sim.storage",
                ResourceKind::StorageBuffer,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedBytes(256)),
        )
        .unwrap();
    let external = graph
        .create_resource(
            ResourceDesc::new(
                "present.image",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 64,
                height: 64,
                depth: 1,
            })
            .with_formats([TextureFormat::Bgra8Unorm])
            .with_initial_state(ResourceState::SampledRead),
        )
        .unwrap();
    let graphics = graph
        .add_pass(
            PassDesc::new("graphics", PassKind::Graphics)
                .write_with(
                    scene,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .write_with(
                    depth,
                    ResourceAccess::DepthStencilAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .read_with(external, ResourceAccess::SampledRead)
                .side_effect(),
        )
        .unwrap();
    let sim = graph
        .add_pass(
            PassDesc::new("sim", PassKind::Compute)
                .write_with(storage, ResourceAccess::StorageWrite)
                .side_effect(),
        )
        .unwrap();
    (graph, scene, depth, storage, external, graphics, sim)
}

struct RecordingRecorder {
    calls: Vec<(String, PassId)>,
    fail_on: Option<PassId>,
}

impl RecordingRecorder {
    fn new() -> Self {
        Self {
            calls: Vec::new(),
            fail_on: None,
        }
    }
}

impl PassRecorder for RecordingRecorder {
    fn record_render_pass(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), resonate_rhi::RhiError> {
        self.calls
            .push((format!("render:{}", context.group_index), context.pass));
        assert_eq!(context.subpass, 0);
        assert!(context.resources.get(ResourceId(0)).is_some());
        if self.fail_on == Some(context.pass) {
            return Err(resonate_rhi::RhiError::InvalidArgument(
                "intentional pass failure".to_string(),
            ));
        }
        Ok(())
    }

    fn record_compute(
        &mut self,
        context: &ComputeRecordContext<'_>,
    ) -> Result<(), resonate_rhi::RhiError> {
        self.calls.push(("compute".to_string(), context.pass));
        if self.fail_on == Some(context.pass) {
            return Err(resonate_rhi::RhiError::InvalidArgument(
                "intentional pass failure".to_string(),
            ));
        }
        Ok(())
    }

    fn record_transfer(
        &mut self,
        context: &TransferRecordContext<'_>,
    ) -> Result<(), resonate_rhi::RhiError> {
        self.calls.push(("transfer".to_string(), context.pass));
        Ok(())
    }
}

#[test]
fn executor_records_barriers_render_pass_groups_and_standalone_passes() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let (graph, _scene, _depth, _storage, external, graphics_pass, sim_pass) = build_graph();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 64,
            height: 64,
        })
        .unwrap();
    let external_handle = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 64,
            height: 64,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: texture_state_for(ResourceState::SampledRead),
        })
        .unwrap();
    let mut external_bindings = BTreeMap::new();
    external_bindings.insert(external, GpuResource::Texture(external_handle));
    let mut recorder = RecordingRecorder::new();
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &external_bindings,
        &mut recorder,
    )
    .unwrap();
    assert_eq!(
        recorder.calls,
        vec![
            ("render:0".to_string(), graphics_pass),
            ("compute".to_string(), sim_pass),
        ]
    );
    assert_eq!(frame.submissions().len(), 2);
    assert!(
        frame
            .submissions()
            .iter()
            .all(|record| record.queue == QueueKind::Graphics)
    );
    assert_eq!(frame.timeline_fences().len(), 1);
    let (completion_fence, completion_value) = frame.completion_fence().unwrap();
    assert_eq!(completion_value, 1);
    assert_eq!(device.fence_value(completion_fence).unwrap(), 1);
    assert_eq!(frame.render_passes().len(), 1);
    assert_eq!(frame.framebuffers().len(), 1);
    assert_eq!(frame.texture_views().len(), 2);
    assert_eq!(frame.resources().owned_count(), 3);
    assert_eq!(frame.resources().external_count(), 1);
    let render_list = frame.submissions()[0].command_list;
    let compute_list = frame.submissions()[1].command_list;
    assert_eq!(
        device.command_list_state(render_list).unwrap(),
        CommandListState::Submitted
    );
    assert_eq!(
        device.command_list_state(compute_list).unwrap(),
        CommandListState::Submitted
    );
    let recorded_barriers = device.command_list_barriers(render_list).unwrap();
    assert!(
        recorded_barriers
            .iter()
            .any(|barrier| matches!(barrier, resonate_rhi::Barrier::Texture(_)))
    );
    let compute_barriers = device.command_list_barriers(compute_list).unwrap();
    assert!(
        compute_barriers
            .iter()
            .any(|barrier| matches!(barrier, resonate_rhi::Barrier::Buffer(_)))
    );
    let passes = device.command_list_render_passes(render_list).unwrap();
    assert_eq!(passes.len(), 1);
    assert_eq!(passes[0].render_area.width, 64);
    assert_eq!(passes[0].render_area.height, 64);

    let texture_handles: Vec<_> = frame
        .resources()
        .resources()
        .values()
        .filter_map(|resource| resource.as_texture())
        .collect();
    let framebuffer = frame.framebuffers()[0];
    frame.destroy(&device).unwrap();
    assert!(device.texture_desc(texture_handles[0]).is_err());
    assert!(device.texture_desc(external_handle).is_ok());
    assert!(matches!(
        device.framebuffer_desc(framebuffer),
        Err(resonate_rhi::RhiError::InvalidHandle("framebuffer"))
    ));
}

#[test]
fn executor_cleans_up_on_recorder_failure() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let (graph, _scene, _depth, _storage, external, graphics_pass, _sim_pass) = build_graph();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 64,
            height: 64,
        })
        .unwrap();
    let external_handle = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 64,
            height: 64,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: texture_state_for(ResourceState::SampledRead),
        })
        .unwrap();
    let mut external_bindings = BTreeMap::new();
    external_bindings.insert(external, GpuResource::Texture(external_handle));
    let mut recorder = RecordingRecorder::new();
    recorder.fail_on = Some(graphics_pass);
    match RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &external_bindings,
        &mut recorder,
    ) {
        Err(RenderExecutionError::PassRecording { pass, .. }) => {
            assert_eq!(pass, graphics_pass);
        }
        Err(other) => panic!("unexpected execution error {other:?}"),
        Ok(_) => panic!("expected recorder failure"),
    }
    // External resources stay alive; creating another frame still works.
    let mut recorder = RecordingRecorder::new();
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &external_bindings,
        &mut recorder,
    )
    .unwrap();
    frame.destroy(&device).unwrap();
    assert!(device.texture_desc(external_handle).is_ok());
}

#[test]
fn executor_lowers_cross_queue_dependencies_to_timeline_fences() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let compute_queue = device.create_queue(QueueKind::Compute).unwrap();
    let mut graph = RenderGraph::new();
    let a = graph
        .create_resource(
            ResourceDesc::new("a", ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedExtent {
                    width: 32,
                    height: 32,
                    depth: 1,
                })
                .with_formats([TextureFormat::Rgba16Float]),
        )
        .unwrap();
    let b = graph
        .create_resource(
            ResourceDesc::new("b", ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedExtent {
                    width: 32,
                    height: 32,
                    depth: 1,
                })
                .with_formats([TextureFormat::Rgba16Float]),
        )
        .unwrap();
    let out = graph
        .create_resource(
            ResourceDesc::new("out", ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedExtent {
                    width: 32,
                    height: 32,
                    depth: 1,
                })
                .with_formats([TextureFormat::Rgba16Float]),
        )
        .unwrap();
    let write_a = graph
        .add_pass(PassDesc::new("write-a", PassKind::Graphics).write_with(
            a,
            ResourceAccess::ColorAttachmentWrite {
                load: AttachmentLoadOp::Clear,
                store: AttachmentStoreOp::Store,
            },
        ))
        .unwrap();
    let compute = graph
        .add_pass(
            PassDesc::new("compute", PassKind::Compute)
                .with_queue_preference(QueuePreference::AsyncCompute)
                .read_with(a, ResourceAccess::StorageRead)
                .write_with(b, ResourceAccess::StorageWrite),
        )
        .unwrap();
    let write_out = graph
        .add_pass(
            PassDesc::new("write-out", PassKind::Graphics)
                .read_with(b, ResourceAccess::SampledRead)
                .write_with(
                    out,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph
        .compile_with_options(GraphCompileOptions {
            supports_async_compute: true,
            supports_compute_queue: true,
            supports_transfer_queue: true,
            color_attachment_budget_bits: 128,
            max_color_attachments: u32::MAX,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    assert_eq!(
        plan.queue_synchronizations().len(),
        2,
        "graph must span graphics and compute queues"
    );
    assert_eq!(plan.pass_queue(write_a), Some(GraphQueueKind::Graphics));
    assert_eq!(plan.pass_queue(compute), Some(GraphQueueKind::Compute));
    assert_eq!(plan.pass_queue(write_out), Some(GraphQueueKind::Graphics));
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let timing_pool = device
        .create_query_pool(QueryPoolDesc {
            query_type: QueryType::Timestamp,
            count: 2,
            ..Default::default()
        })
        .unwrap();
    let mut recorder = RecordingRecorder::new();
    let frame = RenderExecutor::execute_with_timing(
        &device,
        RenderQueues::new(graphics_queue).with_compute(compute_queue),
        &graph,
        &plan,
        &resolution,
        &BTreeMap::new(),
        &mut recorder,
        RenderTiming {
            query_pool: timing_pool,
            start_query: 0,
            end_query: 1,
        },
    )
    .unwrap();
    assert_eq!(
        recorder.calls,
        vec![
            ("render:0".to_string(), write_a),
            ("compute".to_string(), compute),
            ("render:1".to_string(), write_out),
        ]
    );
    assert_eq!(
        frame
            .submissions()
            .iter()
            .map(|record| record.queue)
            .collect::<Vec<_>>(),
        vec![
            QueueKind::Graphics,
            QueueKind::Compute,
            QueueKind::Graphics,
            QueueKind::Graphics,
        ]
    );
    assert_eq!(frame.timeline_fences().len(), 3);
    let (completion_fence, completion_value) = frame.completion_fence().unwrap();
    assert_eq!(completion_value, 1);
    assert_eq!(device.fence_value(completion_fence).unwrap(), 1);
    let timing = device.query_pool_results(timing_pool, 0, 2).unwrap();
    assert!(timing[0].is_some());
    assert!(timing[1].is_some());
    assert!(timing[1] > timing[0]);
    let fences = frame.timeline_fences().to_vec();
    frame.destroy(&device).unwrap();
    for fence in fences {
        assert!(device.fence_value(fence).is_err());
    }
    device.destroy_query_pool(timing_pool).unwrap();
}

struct NoopInputRecorder;

impl PassRecorder for NoopInputRecorder {}

#[test]
fn executor_binds_input_attachments_to_render_pass_and_framebuffer() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let input = graph
        .create_resource(
            ResourceDesc::new(
                "scene.input",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_initial_state(ResourceState::InputAttachment),
        )
        .unwrap();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("graphics", PassKind::Graphics)
                .read_with(input, ResourceAccess::InputAttachmentRead)
                .write_with(
                    color,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let input_handle = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 32,
            height: 32,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 1,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::INPUT_ATTACHMENT | TextureUsage::SAMPLED,
            memory: MemoryKind::DeviceLocal,
            initial_state: texture_state_for(ResourceState::InputAttachment),
        })
        .unwrap();
    let mut external = BTreeMap::new();
    external.insert(input, GpuResource::Texture(input_handle));
    let mut recorder = NoopInputRecorder;
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &external,
        &mut recorder,
    )
    .unwrap();
    assert_eq!(frame.resources().owned_count(), 1);
    assert_eq!(frame.resources().external_count(), 1);
    assert_eq!(frame.render_passes().len(), 1);
    assert_eq!(frame.framebuffers().len(), 1);
    assert_eq!(frame.texture_views().len(), 2);
    let render_pass = device.render_pass_desc(frame.render_passes()[0]).unwrap();
    assert_eq!(render_pass.color_attachments.len(), 1);
    assert_eq!(render_pass.input_attachments.len(), 1);
    assert_eq!(
        render_pass.input_attachments[0].format,
        TextureFormat::Rgba8Unorm
    );
    let framebuffer = device.framebuffer_desc(frame.framebuffers()[0]).unwrap();
    assert_eq!(framebuffer.input_attachments.len(), 1);
    assert_eq!(framebuffer.width, 32);
    let input_layouts = device.texture_layouts(input_handle).unwrap();
    assert_eq!(
        input_layouts,
        vec![resonate_rhi::TextureLayout::ShaderReadOnlyOptimal]
    );
    frame.destroy(&device).unwrap();
    assert!(device.texture_desc(input_handle).is_ok());
    device.destroy_texture(input_handle).unwrap();
}

struct SubpassRecordingRecorder {
    calls: Vec<(PassId, u32)>,
}

impl PassRecorder for SubpassRecordingRecorder {
    fn record_render_pass(
        &mut self,
        context: &RenderPassRecordContext<'_>,
    ) -> Result<(), resonate_rhi::RhiError> {
        self.calls.push((context.pass, context.subpass));
        Ok(())
    }
}

#[test]
fn executor_advances_rhi_subpasses_from_render_pass_group_lowering() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([TextureFormat::Rgba16Float]),
        )
        .unwrap();
    let depth = graph
        .create_resource(
            ResourceDesc::new(
                "scene.depth",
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
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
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
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                ),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .read_with(depth, ResourceAccess::DepthStencilRead)
                .write_with(
                    color,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Load,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    assert_eq!(plan.render_pass_groups()[0].passes, vec![p0, p1]);
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let mut recorder = SubpassRecordingRecorder { calls: Vec::new() };
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &BTreeMap::new(),
        &mut recorder,
    )
    .unwrap();
    assert_eq!(recorder.calls, vec![(p0, 0), (p1, 1)]);
    assert_eq!(frame.render_passes().len(), 1);
    let render_pass = device.render_pass_desc(frame.render_passes()[0]).unwrap();
    assert_eq!(render_pass.subpass_count, 2);
    assert!(!render_pass.subpass_dependencies.is_empty());
    assert!(render_pass.subpass_dependencies.iter().any(|dependency| {
        dependency.src_subpass == resonate_rhi::SubpassDependencyEndpoint::Subpass(0)
            && dependency.dst_subpass == resonate_rhi::SubpassDependencyEndpoint::Subpass(1)
            && dependency.region
                == Some(resonate_rhi::SubpassDependencyRegion {
                    attachment: 1,
                    aspect: resonate_rhi::TextureAspect::Depth,
                })
    }));
    assert!(render_pass.subpass_dependencies.iter().any(|dependency| {
        dependency.region
            == Some(resonate_rhi::SubpassDependencyRegion {
                attachment: 0,
                aspect: resonate_rhi::TextureAspect::Color,
            })
    }));
    let list = frame.submissions()[0].command_list;
    let commands = device.command_list_commands(list).unwrap();
    assert!(
        commands.contains(&resonate_rhi::RecordedCommand::NextSubpass(1)),
        "executor must emit NextSubpass between grouped passes"
    );
    let recorded_barriers = device.command_list_barriers(list).unwrap();
    assert_eq!(
        recorded_barriers.len(),
        2,
        "inter-subpass barriers must be expressed by subpass dependencies, not hoisted before begin_render_pass"
    );
    frame.destroy(&device).unwrap();
}

#[test]
fn executor_lowers_resolve_pair_into_render_pass_and_framebuffer() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let msaa = graph
        .create_resource(
            ResourceDesc::new(
                "scene.msaa",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_sample_counts([4]),
        )
        .unwrap();
    let resolved = graph
        .create_resource(
            ResourceDesc::new(
                "scene.resolved",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_sample_counts([1]),
        )
        .unwrap();
    let pass = graph
        .add_pass(
            PassDesc::new("resolve", PassKind::Graphics)
                .read_with(msaa, ResourceAccess::ResolveSource)
                .write_with(
                    msaa,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::DontCare,
                    },
                )
                .write_with(resolved, ResourceAccess::ResolveTarget)
                .side_effect(),
        )
        .unwrap();
    graph.mark_output(resolved).unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 16,
            height: 16,
        })
        .unwrap();
    let mut recorder = SubpassRecordingRecorder { calls: Vec::new() };
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &BTreeMap::new(),
        &mut recorder,
    )
    .unwrap();
    assert_eq!(recorder.calls, vec![(pass, 0)]);
    let render_pass = device.render_pass_desc(frame.render_passes()[0]).unwrap();
    assert_eq!(render_pass.color_attachments.len(), 1);
    assert_eq!(render_pass.color_attachments[0].sample_count, 4);
    assert_eq!(render_pass.resolve_attachments.len(), 1);
    assert_eq!(render_pass.resolve_attachments[0].color_attachment, 0);
    assert_eq!(
        render_pass.resolve_attachments[0].format,
        TextureFormat::Rgba8Unorm
    );
    let framebuffer = frame.framebuffers()[0];
    let framebuffer_desc = device.framebuffer_desc(framebuffer).unwrap();
    assert!(framebuffer_desc.color_attachments[0].resolve_view.is_some());
    let resolve_view = framebuffer_desc.color_attachments[0].resolve_view.unwrap();
    let resolve_view_desc = device.texture_view_desc(resolve_view).unwrap();
    let resolve_texture = device.texture_desc(resolve_view_desc.texture).unwrap();
    assert_eq!(resolve_texture.sample_count, 1);
    frame.destroy(&device).unwrap();
}

#[test]
fn executor_hoists_first_use_transition_for_attachment_introduced_by_later_subpass() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let color_a = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color_a",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([TextureFormat::Rgba16Float]),
        )
        .unwrap();
    let depth = graph
        .create_resource(
            ResourceDesc::new(
                "scene.depth",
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
    let color_b = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color_b",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::ViewportScale {
                numerator: 1,
                denominator: 1,
            })
            .with_formats([TextureFormat::Rgba16Float]),
        )
        .unwrap();
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color_a,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .write_with(
                    depth,
                    ResourceAccess::DepthStencilAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                ),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .read_with(depth, ResourceAccess::DepthStencilRead)
                .write_with(
                    color_a,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Load,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .write_with(
                    color_b,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    assert_eq!(plan.render_pass_groups()[0].passes, vec![p0, p1]);
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let mut recorder = SubpassRecordingRecorder { calls: Vec::new() };
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &BTreeMap::new(),
        &mut recorder,
    )
    .unwrap();
    assert_eq!(recorder.calls, vec![(p0, 0), (p1, 1)]);
    let list = frame.submissions()[0].command_list;
    let barriers = device.command_list_barriers(list).unwrap();
    assert_eq!(barriers.len(), 3);
    assert!(barriers.iter().all(|barrier| matches!(
        barrier,
        resonate_rhi::Barrier::Texture(texture)
            if texture.layout_before == resonate_rhi::TextureLayout::Undefined
    )));
    let render_pass = device.render_pass_desc(frame.render_passes()[0]).unwrap();
    assert_eq!(render_pass.color_attachments.len(), 2);
    assert!(render_pass.depth_stencil.is_some());
    assert_eq!(render_pass.subpass_count, 2);
    assert!(render_pass.subpass_dependencies.iter().any(|dependency| {
        dependency.region
            == Some(resonate_rhi::SubpassDependencyRegion {
                attachment: 2,
                aspect: resonate_rhi::TextureAspect::Depth,
            })
    }));
    frame.destroy(&device).unwrap();
}

#[test]
fn executor_lowers_transfer_resolve_pair_into_resolve_command_with_transfer_layouts() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let msaa = graph
        .create_resource(
            ResourceDesc::new(
                "scene.msaa",
                ResourceKind::Texture2D,
                ResourceLifetime::External,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_sample_counts([4])
            .with_initial_state(ResourceState::ResolveSource),
        )
        .unwrap();
    let resolved = graph
        .create_resource(
            ResourceDesc::new(
                "scene.resolved",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm])
            .with_sample_counts([1]),
        )
        .unwrap();
    let pass = graph
        .add_pass(
            PassDesc::new("resolve-transfer", PassKind::Transfer)
                .read_with(msaa, ResourceAccess::ResolveSource)
                .write_with(resolved, ResourceAccess::ResolveTarget)
                .side_effect(),
        )
        .unwrap();
    graph.mark_output(resolved).unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 16,
            height: 16,
        })
        .unwrap();
    let msaa_handle = device
        .create_texture(TextureDesc {
            dimension: TextureDimension::D2,
            width: 16,
            height: 16,
            depth_or_layers: 1,
            mip_levels: 1,
            sample_count: 4,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsage::COLOR_ATTACHMENT | TextureUsage::COPY_SRC,
            memory: MemoryKind::DeviceLocal,
            initial_state: texture_state_for(ResourceState::ResolveSource),
        })
        .unwrap();
    let mut external = BTreeMap::new();
    external.insert(msaa, GpuResource::Texture(msaa_handle));
    let mut recorder = SubpassRecordingRecorder { calls: Vec::new() };
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &external,
        &mut recorder,
    )
    .unwrap();
    assert_eq!(plan.passes(), &[pass]);
    assert!(recorder.calls.is_empty());
    let list = frame.submissions()[0].command_list;
    let resolves = device.command_list_texture_resolves(list).unwrap();
    assert_eq!(resolves.len(), 1);
    assert_eq!(resolves[0].src.texture, msaa_handle);
    let resolved_texture = frame
        .resources()
        .get(resolved)
        .unwrap()
        .as_texture()
        .unwrap();
    assert_eq!(resolves[0].dst.texture, resolved_texture);
    assert_eq!(
        resolves[0].src.extent,
        resonate_rhi::TextureExtent::new(16, 16, 1)
    );
    frame.destroy(&device).unwrap();
}

#[test]
fn executor_keeps_subpass_hazards_inside_render_pass_dependencies() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    let depth = graph
        .create_resource(
            ResourceDesc::new(
                "scene.depth",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::D32Float]),
        )
        .unwrap();
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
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
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    color,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Load,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .read_with(depth, ResourceAccess::DepthStencilRead)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    assert_eq!(plan.render_pass_group(0).unwrap().passes, vec![p0, p1]);
    assert_eq!(plan.barriers_before(p0).count(), 2);
    assert_eq!(plan.barriers_before(p1).count(), 2);
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let mut recorder = SubpassRecordingRecorder { calls: Vec::new() };
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &BTreeMap::new(),
        &mut recorder,
    )
    .unwrap();
    assert_eq!(recorder.calls, vec![(p0, 0), (p1, 1)]);
    let list = frame.submissions()[0].command_list;
    let barriers = device.command_list_barriers(list).unwrap();
    assert_eq!(
        barriers.len(),
        2,
        "subpass RAW/WAW hazards must be left to render pass subpass dependencies"
    );
    for barrier in &barriers {
        match barrier {
            resonate_rhi::Barrier::Texture(texture) => {
                assert_ne!(texture.layout_before, texture.layout_after);
            }
            resonate_rhi::Barrier::Buffer(_) => panic!("unexpected buffer barrier"),
            _ => {}
        }
    }
    frame.destroy(&device).unwrap();
}

#[test]
fn executor_lowers_color_to_input_subpass_attachment_transition() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .read_with(color, ResourceAccess::InputAttachmentRead)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    assert_eq!(plan.render_pass_group(0).unwrap().passes, vec![p0, p1]);
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let mut recorder = SubpassRecordingRecorder { calls: Vec::new() };
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &BTreeMap::new(),
        &mut recorder,
    )
    .unwrap();
    assert_eq!(recorder.calls, vec![(p0, 0), (p1, 1)]);
    assert_eq!(frame.render_passes().len(), 1);
    let render_pass = device.render_pass_desc(frame.render_passes()[0]).unwrap();
    assert_eq!(render_pass.subpass_count, 2);
    assert_eq!(render_pass.color_attachments.len(), 1);
    assert!(render_pass.input_attachments.is_empty());
    assert_eq!(render_pass.subpass_attachments.len(), 2);
    assert_eq!(
        render_pass.subpass_attachments[0].color_attachments,
        vec![0]
    );
    assert!(
        render_pass.subpass_attachments[0]
            .input_attachments
            .is_empty()
    );
    assert!(
        render_pass.subpass_attachments[1]
            .color_attachments
            .is_empty()
    );
    assert_eq!(
        render_pass.subpass_attachments[1].input_attachments,
        vec![0]
    );
    let dependency = render_pass
        .subpass_dependencies
        .iter()
        .find(|dependency| {
            dependency.src_subpass == resonate_rhi::SubpassDependencyEndpoint::Subpass(0)
                && dependency.dst_subpass == resonate_rhi::SubpassDependencyEndpoint::Subpass(1)
        })
        .unwrap();
    assert_eq!(
        dependency.src_stage,
        resonate_rhi::PipelineStage::RENDER_TARGET
    );
    assert_eq!(
        dependency.dst_stage,
        resonate_rhi::PipelineStage::FRAGMENT_SHADER
    );
    assert_eq!(
        dependency.src_access,
        resonate_rhi::AccessFlags::COLOR_ATTACHMENT_WRITE
    );
    assert_eq!(
        dependency.dst_access,
        resonate_rhi::AccessFlags::INPUT_ATTACHMENT_READ
    );
    let list = frame.submissions()[0].command_list;
    let barriers = device.command_list_barriers(list).unwrap();
    assert_eq!(barriers.len(), 1);
    assert!(
        device
            .command_list_commands(list)
            .unwrap()
            .contains(&resonate_rhi::RecordedCommand::NextSubpass(1))
    );
    frame.destroy(&device).unwrap();
}

#[test]
fn executor_preserves_attachments_across_gap_subpasses() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let color_a = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color-a",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    let color_b = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color-b",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    color_a,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write_with(
                    color_b,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let p2 = graph
        .add_pass(
            PassDesc::new("p2", PassKind::Graphics)
                .write_with(
                    color_a,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Load,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    let resolution = graph
        .resolve(ViewportExtent {
            width: 16,
            height: 16,
        })
        .unwrap();
    let mut recorder = SubpassRecordingRecorder { calls: Vec::new() };
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &BTreeMap::new(),
        &mut recorder,
    )
    .unwrap();
    assert_eq!(recorder.calls, vec![(p0, 0), (p1, 1), (p2, 2)]);
    let render_pass = device.render_pass_desc(frame.render_passes()[0]).unwrap();
    assert_eq!(render_pass.subpass_count, 3);
    assert_eq!(render_pass.color_attachments.len(), 2);
    assert_eq!(
        render_pass.subpass_attachments[0].color_attachments,
        vec![0]
    );
    assert_eq!(
        render_pass.subpass_attachments[1].color_attachments,
        vec![1]
    );
    assert_eq!(
        render_pass.subpass_attachments[1].preserve_attachments,
        vec![0]
    );
    assert_eq!(
        render_pass.subpass_attachments[2].color_attachments,
        vec![0]
    );
    assert!(
        render_pass.subpass_attachments[2]
            .preserve_attachments
            .is_empty()
    );
    frame.destroy(&device).unwrap();
}

#[test]
fn executor_rejects_mismatched_render_pass_group_attachment_extents() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let color_a = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color-a",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    let color_b = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color-b",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("mismatch", PassKind::Graphics)
                .write_with(
                    color_a,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .write_with(
                    color_b,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let mut recorder = SubpassRecordingRecorder { calls: Vec::new() };
    let error = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &BTreeMap::new(),
        &mut recorder,
    )
    .unwrap_err();
    assert!(matches!(
        error,
        RenderExecutionError::InvalidFramebufferContract(group, ref message)
            if group == 0
                && message.contains("does not match render pass group extent 32x32x1")
    ));
}

#[test]
fn executor_uses_lazy_transient_attachments_when_device_supports_memoryless() {
    let device = make_device();
    assert!(device.caps().features.memoryless_attachments);
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.transient",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("transient", PassKind::Graphics)
                .write_with(
                    color,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::DontCare,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert!(plan.render_pass_group_lowering(0).unwrap().attachments[0].memoryless_candidate);
    let resolution = graph
        .resolve(ViewportExtent {
            width: 16,
            height: 16,
        })
        .unwrap();
    let mut recorder = SubpassRecordingRecorder { calls: Vec::new() };
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &BTreeMap::new(),
        &mut recorder,
    )
    .unwrap();
    let handle = frame.resources().get(color).unwrap().as_texture().unwrap();
    let desc = device.texture_desc(handle).unwrap();
    assert_eq!(desc.memory, MemoryKind::Lazy);
    assert!(desc.usage.contains(TextureUsage::TRANSIENT_ATTACHMENT));
    assert!(desc.usage.contains(TextureUsage::COLOR_ATTACHMENT));
    assert!(!desc.usage.contains(TextureUsage::SAMPLED));
    assert!(!desc.usage.contains(TextureUsage::COPY_SRC));
    frame.destroy(&device).unwrap();
}

#[test]
fn executor_lowers_depth_resolve_pair_into_render_pass_and_framebuffer() {
    use resonate_render::graph::DepthStencilResolveMode;
    use resonate_rhi::TextureAspect;

    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let depth_msaa = graph
        .create_resource(
            ResourceDesc::new(
                "depth.msaa",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::D32Float])
            .with_sample_counts([4]),
        )
        .unwrap();
    let depth_resolved = graph
        .create_resource(
            ResourceDesc::new(
                "depth.resolved",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::D32Float])
            .with_sample_counts([1]),
        )
        .unwrap();
    let pass = graph
        .add_pass(
            PassDesc::new("depth-resolve", PassKind::Graphics)
                .read_with(depth_msaa, ResourceAccess::ResolveSource)
                .write_with(
                    depth_msaa,
                    ResourceAccess::DepthStencilAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::DontCare,
                    },
                )
                .write_with(depth_resolved, ResourceAccess::ResolveTarget)
                .with_depth_resolve_modes(
                    DepthStencilResolveMode::Average,
                    DepthStencilResolveMode::SampleZero,
                )
                .side_effect(),
        )
        .unwrap();
    graph.mark_output(depth_resolved).unwrap();
    let plan = graph.compile().unwrap();
    let resolution = graph
        .resolve(ViewportExtent {
            width: 16,
            height: 16,
        })
        .unwrap();
    let mut recorder = SubpassRecordingRecorder { calls: Vec::new() };
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &BTreeMap::new(),
        &mut recorder,
    )
    .unwrap();
    assert_eq!(recorder.calls, vec![(pass, 0)]);
    let render_pass = device.render_pass_desc(frame.render_passes()[0]).unwrap();
    assert!(render_pass.color_attachments.is_empty());
    let depth = render_pass.depth_stencil.expect("depth attachment exists");
    assert_eq!(depth.format, TextureFormat::D32Float);
    assert_eq!(depth.sample_count, 4);
    assert_eq!(depth.resolve_format, Some(TextureFormat::D32Float));
    assert_eq!(depth.depth_resolve_mode, DepthStencilResolveMode::Average);
    assert_eq!(
        depth.stencil_resolve_mode,
        DepthStencilResolveMode::SampleZero
    );
    let framebuffer = frame.framebuffers()[0];
    let framebuffer_desc = device.framebuffer_desc(framebuffer).unwrap();
    let depth_attachment = framebuffer_desc
        .depth_stencil
        .expect("depth attachment exists");
    let resolve_view = depth_attachment
        .resolve_view
        .expect("depth resolve view exists");
    let resolve_view_desc = device.texture_view_desc(resolve_view).unwrap();
    assert_eq!(resolve_view_desc.aspect, TextureAspect::Depth);
    let resolve_texture = device.texture_desc(resolve_view_desc.texture).unwrap();
    assert_eq!(resolve_texture.sample_count, 1);
    assert_eq!(resolve_texture.format, TextureFormat::D32Float);
    frame.destroy(&device).unwrap();
}

#[test]
fn executor_lowers_depth_to_input_subpass_attachment_transition() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let mut graph = RenderGraph::new();
    let depth = graph
        .create_resource(
            ResourceDesc::new(
                "scene.depth",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 32,
                height: 32,
                depth: 1,
            })
            .with_formats([TextureFormat::D32Float]),
        )
        .unwrap();
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write_with(
                    depth,
                    ResourceAccess::DepthStencilAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .read_with(depth, ResourceAccess::InputAttachmentRead)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    assert_eq!(plan.render_pass_group(0).unwrap().passes, vec![p0, p1]);
    let resolution = graph
        .resolve(ViewportExtent {
            width: 32,
            height: 32,
        })
        .unwrap();
    let mut recorder = SubpassRecordingRecorder { calls: Vec::new() };
    let frame = RenderExecutor::execute(
        &device,
        RenderQueues::new(graphics_queue),
        &graph,
        &plan,
        &resolution,
        &BTreeMap::new(),
        &mut recorder,
    )
    .unwrap();
    assert_eq!(recorder.calls, vec![(p0, 0), (p1, 1)]);
    assert_eq!(frame.render_passes().len(), 1);
    let render_pass = device.render_pass_desc(frame.render_passes()[0]).unwrap();
    assert_eq!(render_pass.subpass_count, 2);
    assert!(render_pass.color_attachments.is_empty());
    assert!(render_pass.input_attachments.is_empty());
    assert!(render_pass.depth_stencil.is_some());
    assert_eq!(render_pass.subpass_attachments.len(), 2);
    assert!(render_pass.subpass_attachments[0].depth_stencil);
    assert!(
        render_pass.subpass_attachments[0]
            .input_attachments
            .is_empty()
    );
    assert!(!render_pass.subpass_attachments[1].depth_stencil);
    assert_eq!(
        render_pass.subpass_attachments[1].input_attachments,
        vec![0]
    );
    let dependency = render_pass
        .subpass_dependencies
        .iter()
        .find(|dependency| {
            dependency.src_subpass == resonate_rhi::SubpassDependencyEndpoint::Subpass(0)
                && dependency.dst_subpass == resonate_rhi::SubpassDependencyEndpoint::Subpass(1)
        })
        .unwrap();
    assert_eq!(
        dependency.src_stage,
        resonate_rhi::PipelineStage::DEPTH_STENCIL
    );
    assert_eq!(
        dependency.dst_stage,
        resonate_rhi::PipelineStage::FRAGMENT_SHADER
    );
    assert_eq!(
        dependency.src_access,
        resonate_rhi::AccessFlags::DEPTH_STENCIL_WRITE
    );
    assert_eq!(
        dependency.dst_access,
        resonate_rhi::AccessFlags::INPUT_ATTACHMENT_READ
    );
    let list = frame.submissions()[0].command_list;
    let barriers = device.command_list_barriers(list).unwrap();
    assert_eq!(barriers.len(), 1);
    assert!(
        device
            .command_list_commands(list)
            .unwrap()
            .contains(&resonate_rhi::RecordedCommand::NextSubpass(1))
    );
    frame.destroy(&device).unwrap();
}

#[test]
fn execute_cached_with_slots_keeps_multi_queue_path() {
    let device = make_device();
    let graphics_queue = device.create_queue(QueueKind::Graphics).unwrap();
    let compute_queue = device.create_queue(QueueKind::Compute).unwrap();
    let mut graph = RenderGraph::new();
    let mut texture = |name: &str| {
        graph
            .create_resource(
                ResourceDesc::new(name, ResourceKind::Texture2D, ResourceLifetime::Transient)
                    .with_size(SizeExpr::FixedExtent {
                        width: 16,
                        height: 16,
                        depth: 1,
                    })
                    .with_formats([TextureFormat::Rgba16Float]),
            )
            .unwrap()
    };
    let a = texture("a");
    let b = texture("b");
    let out = texture("out");
    graph
        .add_pass(PassDesc::new("write-a", PassKind::Graphics).write_with(
            a,
            ResourceAccess::ColorAttachmentWrite {
                load: AttachmentLoadOp::Clear,
                store: AttachmentStoreOp::Store,
            },
        ))
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("compute", PassKind::Compute)
                .with_queue_preference(QueuePreference::AsyncCompute)
                .read_with(a, ResourceAccess::StorageRead)
                .write_with(b, ResourceAccess::StorageWrite),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("write-out", PassKind::Graphics)
                .read_with(b, ResourceAccess::SampledRead)
                .write_with(
                    out,
                    ResourceAccess::ColorAttachmentWrite {
                        load: AttachmentLoadOp::Clear,
                        store: AttachmentStoreOp::Store,
                    },
                )
                .side_effect(),
        )
        .unwrap();
    let plan = graph
        .compile_with_options(GraphCompileOptions {
            supports_async_compute: true,
            supports_compute_queue: true,
            supports_transfer_queue: true,
            color_attachment_budget_bits: 128,
            max_color_attachments: u32::MAX,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    assert!(plan.queue_submissions().len() > 1);
    let resolution = graph
        .resolve(ViewportExtent {
            width: 16,
            height: 16,
        })
        .unwrap();
    let external = BTreeMap::new();
    let mut cache = RenderFrameCache::new(&device, &graph, &plan, &resolution, &external).unwrap();
    let slots = std::sync::Arc::new(CommandSlotPool::new(
        device.caps().features.timeline_semaphores,
    ));
    let mut recorder = RecordingRecorder::new();
    let commands = RenderExecutor::execute_cached_with_slots(
        &device,
        RenderQueues::new(graphics_queue).with_compute(compute_queue),
        &graph,
        &plan,
        &cache,
        &mut recorder,
        None,
        None,
        &slots,
    )
    .unwrap();
    assert_eq!(
        slots.created_slots(),
        0,
        "multi-queue frames keep the per-frame command path"
    );
    assert_eq!(commands.submissions().len(), 4);
    if let Some((fence, value)) = commands.completion_fence() {
        device.wait_fence(fence, value).unwrap();
    }
    commands.destroy(&device).unwrap();
    cache.destroy(&device).unwrap();
}
