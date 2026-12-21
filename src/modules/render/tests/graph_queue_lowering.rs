use resonate_render::graph::{
    DependencyReason, GraphCompileOptions, PassDesc, PassKind, QueueKind, QueuePreference,
    QueueSignalPlan, QueueSubmissionPlan, QueueWaitPlan, QueueWorkItem, RenderGraph, ResourceDesc,
    ResourceKind, ResourceLifetime,
};

fn texture(graph: &mut RenderGraph, name: &str) -> resonate_render::graph::ResourceId {
    graph
        .create_resource(ResourceDesc::new(
            name,
            ResourceKind::Texture2D,
            ResourceLifetime::Transient,
        ))
        .unwrap()
}

#[test]
fn queue_submission_groups_graphics_render_passes_into_one_item() {
    let mut graph = RenderGraph::new();
    let color = texture(&mut graph, "color");
    let p0 = graph
        .add_pass(
            PassDesc::new("p0", PassKind::Graphics)
                .write(color)
                .side_effect(),
        )
        .unwrap();
    let p1 = graph
        .add_pass(
            PassDesc::new("p1", PassKind::Graphics)
                .write(color)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.render_pass_groups().len(), 1);
    assert_eq!(plan.queue_submissions().len(), 1);
    let graphics = plan.queue_submission(QueueKind::Graphics).unwrap();
    assert_eq!(
        graphics.items,
        vec![QueueWorkItem::RenderPass {
            group_index: 0,
            passes: vec![p0, p1],
        }]
    );
    assert!(graphics.waits.is_empty());
    assert!(graphics.signals.is_empty());
    assert!(plan.queue_submission(QueueKind::Compute).is_none());
    assert!(plan.queue_submission(QueueKind::Transfer).is_none());
    let dump = graph.dump_plan(&plan);
    assert!(dump.contains("queue_submissions: 1\n"));
    assert!(dump.contains("queue Graphics: items=1 waits=0 signals=0\n"));
    assert!(dump.contains("render_pass group=0 passes=[p0#0, p1#1]\n"));
}

#[test]
fn queue_submission_lowers_cross_queue_waits_and_signal_values() {
    let mut graph = RenderGraph::new();
    let a = texture(&mut graph, "a");
    let b = texture(&mut graph, "b");
    let out = texture(&mut graph, "out");
    let graphics_write = graph
        .add_pass(PassDesc::new("graphics-write", PassKind::Graphics).write(a))
        .unwrap();
    let async_compute = graph
        .add_pass(
            PassDesc::new("async-compute", PassKind::Compute)
                .with_queue_preference(QueuePreference::AsyncCompute)
                .read(a)
                .write(b),
        )
        .unwrap();
    let graphics_read = graph
        .add_pass(
            PassDesc::new("graphics-read", PassKind::Graphics)
                .read(b)
                .write(out)
                .side_effect(),
        )
        .unwrap();
    let plan = graph
        .compile_with_options(GraphCompileOptions {
            supports_async_compute: true,
            ..GraphCompileOptions::default()
        })
        .unwrap();
    assert_eq!(
        plan.queue_submissions(),
        &[
            QueueSubmissionPlan {
                queue: QueueKind::Graphics,
                items: vec![
                    QueueWorkItem::RenderPass {
                        group_index: 0,
                        passes: vec![graphics_write],
                    },
                    QueueWorkItem::RenderPass {
                        group_index: 1,
                        passes: vec![graphics_read],
                    },
                ],
                waits: vec![QueueWaitPlan {
                    before_pass: graphics_read,
                    from_pass: async_compute,
                    from_queue: QueueKind::Compute,
                    value: 1,
                    reason: DependencyReason::ReadAfterWrite { resource: b },
                }],
                signals: vec![QueueSignalPlan {
                    after_pass: graphics_write,
                    value: 1,
                }],
            },
            QueueSubmissionPlan {
                queue: QueueKind::Compute,
                items: vec![QueueWorkItem::StandalonePass(async_compute)],
                waits: vec![QueueWaitPlan {
                    before_pass: async_compute,
                    from_pass: graphics_write,
                    from_queue: QueueKind::Graphics,
                    value: 1,
                    reason: DependencyReason::ReadAfterWrite { resource: a },
                }],
                signals: vec![QueueSignalPlan {
                    after_pass: async_compute,
                    value: 1,
                }],
            },
        ]
    );
    let dump = graph.dump_plan(&plan);
    assert!(dump.contains("queue_submissions: 2\n"));
    assert!(dump.contains("queue Graphics: items=2 waits=1 signals=1\n"));
    assert!(dump.contains("queue Compute: items=1 waits=1 signals=1\n"));
    assert!(dump.contains("render_pass group=0 passes=[graphics-write#0]\n"));
    assert!(dump.contains("wait before graphics-read#2 <- async-compute#1(Compute) value=1"));
    assert!(dump.contains("signal after async-compute#1 value=1\n"));
}

#[test]
fn queue_submission_falls_back_to_graphics_when_async_compute_is_unavailable() {
    let mut graph = RenderGraph::new();
    let a = texture(&mut graph, "a");
    let b = texture(&mut graph, "b");
    let out = texture(&mut graph, "out");
    let graphics_write = graph
        .add_pass(PassDesc::new("graphics-write", PassKind::Graphics).write(a))
        .unwrap();
    let compute = graph
        .add_pass(
            PassDesc::new("compute", PassKind::Compute)
                .with_queue_preference(QueuePreference::AsyncCompute)
                .read(a)
                .write(b),
        )
        .unwrap();
    let graphics_read = graph
        .add_pass(
            PassDesc::new("graphics-read", PassKind::Graphics)
                .read(b)
                .write(out)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.queue_submissions().len(), 1);
    let graphics = plan.queue_submission(QueueKind::Graphics).unwrap();
    assert_eq!(
        graphics.items,
        vec![
            QueueWorkItem::RenderPass {
                group_index: 0,
                passes: vec![graphics_write],
            },
            QueueWorkItem::StandalonePass(compute),
            QueueWorkItem::RenderPass {
                group_index: 1,
                passes: vec![graphics_read],
            },
        ]
    );
    assert!(graphics.waits.is_empty());
    assert!(graphics.signals.is_empty());
}
