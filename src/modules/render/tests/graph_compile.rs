use resonate_render::graph::{
    DependencyReason, GraphError, PassDesc, PassId, PassKind, RenderGraph, ResourceDesc,
    ResourceKind, ResourceLifetime,
};

fn resource(
    graph: &mut RenderGraph,
    name: &str,
    lifetime: ResourceLifetime,
) -> resonate_render::graph::ResourceId {
    graph
        .create_resource(ResourceDesc::new(name, ResourceKind::Texture2D, lifetime))
        .unwrap()
}

#[test]
fn compiles_diamond_graph_in_deterministic_order_with_raw_edges() {
    let mut graph = RenderGraph::new();
    let a = resource(&mut graph, "a", ResourceLifetime::Transient);
    let b = resource(&mut graph, "b", ResourceLifetime::Transient);
    let c = resource(&mut graph, "c", ResourceLifetime::Transient);
    let out = resource(&mut graph, "out", ResourceLifetime::External);
    let produce = graph
        .add_pass(PassDesc::new("produce", PassKind::Graphics).write(a))
        .unwrap();
    let branch_b = graph
        .add_pass(
            PassDesc::new("branch_b", PassKind::Graphics)
                .read(a)
                .write(b),
        )
        .unwrap();
    let branch_c = graph
        .add_pass(
            PassDesc::new("branch_c", PassKind::Compute)
                .read(a)
                .write(c),
        )
        .unwrap();
    let combine = graph
        .add_pass(
            PassDesc::new("combine", PassKind::Graphics)
                .read(b)
                .read(c)
                .write(out),
        )
        .unwrap();
    graph.mark_output(out).unwrap();

    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[produce, branch_b, branch_c, combine]);
    assert_eq!(plan.resources(), &{
        let mut expected = vec![a, b, c, out];
        expected.sort();
        expected
    });
    let dependencies = plan.dependencies();
    assert!(
        dependencies.contains(&resonate_render::graph::DependencyEdge {
            from: produce,
            to: branch_b,
            reason: DependencyReason::ReadAfterWrite { resource: a },
        })
    );
    assert!(
        dependencies.contains(&resonate_render::graph::DependencyEdge {
            from: produce,
            to: branch_c,
            reason: DependencyReason::ReadAfterWrite { resource: a },
        })
    );
    assert!(
        dependencies.contains(&resonate_render::graph::DependencyEdge {
            from: branch_b,
            to: combine,
            reason: DependencyReason::ReadAfterWrite { resource: b },
        })
    );
    assert!(
        dependencies.contains(&resonate_render::graph::DependencyEdge {
            from: branch_c,
            to: combine,
            reason: DependencyReason::ReadAfterWrite { resource: c },
        })
    );
    assert_eq!(plan.pass_position(combine), Some(3));

    let usage_a = plan.usage(a).unwrap();
    assert_eq!(usage_a.first_pass, Some(produce));
    assert_eq!(usage_a.last_pass, Some(branch_c));
    assert_eq!(usage_a.read_count, 2);
    assert_eq!(usage_a.write_count, 1);
    let usage_out = plan.usage(out).unwrap();
    assert_eq!(usage_out.first_pass, Some(combine));
    assert_eq!(usage_out.last_pass, Some(combine));
    assert_eq!(usage_out.read_count, 0);
    assert_eq!(usage_out.write_count, 1);
}

#[test]
fn war_waw_and_read_modify_write_edges_are_generated() {
    let mut graph = RenderGraph::new();
    let r = resource(&mut graph, "r", ResourceLifetime::Transient);
    let p0 = graph
        .add_pass(PassDesc::new("p0", PassKind::Graphics).write(r))
        .unwrap();
    let p1 = graph
        .add_pass(PassDesc::new("p1", PassKind::Compute).read(r))
        .unwrap();
    let p2 = graph
        .add_pass(PassDesc::new("p2", PassKind::Graphics).write(r))
        .unwrap();
    let p3 = graph
        .add_pass(
            PassDesc::new("p3", PassKind::Transfer)
                .read(r)
                .side_effect(),
        )
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[p0, p1, p2, p3]);
    let dependencies = plan.dependencies();
    assert!(
        dependencies.contains(&resonate_render::graph::DependencyEdge {
            from: p0,
            to: p1,
            reason: DependencyReason::ReadAfterWrite { resource: r },
        })
    );
    assert!(
        dependencies.contains(&resonate_render::graph::DependencyEdge {
            from: p1,
            to: p2,
            reason: DependencyReason::WriteAfterRead { resource: r },
        })
    );
    assert!(
        dependencies.contains(&resonate_render::graph::DependencyEdge {
            from: p0,
            to: p2,
            reason: DependencyReason::WriteAfterWrite { resource: r },
        })
    );
    assert!(
        dependencies.contains(&resonate_render::graph::DependencyEdge {
            from: p2,
            to: p3,
            reason: DependencyReason::ReadAfterWrite { resource: r },
        })
    );
    assert!(!dependencies.iter().any(|edge| edge.from == edge.to));

    let mut rmw_graph = RenderGraph::new();
    let target = resource(&mut rmw_graph, "target", ResourceLifetime::Transient);
    let write = rmw_graph
        .add_pass(PassDesc::new("write", PassKind::Graphics).write(target))
        .unwrap();
    let modify = rmw_graph
        .add_pass(
            PassDesc::new("modify", PassKind::Graphics)
                .read(target)
                .write(target),
        )
        .unwrap();
    let read = rmw_graph
        .add_pass(
            PassDesc::new("read", PassKind::Transfer)
                .read(target)
                .side_effect(),
        )
        .unwrap();
    let plan = rmw_graph.compile().unwrap();
    assert_eq!(plan.passes(), &[write, modify, read]);
    let dependencies = plan.dependencies();
    assert!(dependencies.iter().any(|edge| edge.from == write
        && edge.to == modify
        && edge.reason == DependencyReason::ReadAfterWrite { resource: target }));
    assert!(dependencies.iter().any(|edge| edge.from == modify
        && edge.to == read
        && edge.reason == DependencyReason::ReadAfterWrite { resource: target }));
    assert!(!dependencies.iter().any(|edge| edge.from == edge.to));
}

#[test]
fn culling_keeps_only_root_reachable_passes_and_their_resources() {
    let mut graph = RenderGraph::new();
    let dead = resource(&mut graph, "dead", ResourceLifetime::Transient);
    let out = resource(&mut graph, "out", ResourceLifetime::External);
    let dead_producer = graph
        .add_pass(PassDesc::new("dead_producer", PassKind::Graphics).write(dead))
        .unwrap();
    let dead_consumer = graph
        .add_pass(PassDesc::new("dead_consumer", PassKind::Graphics).read(dead))
        .unwrap();
    let live = graph
        .add_pass(PassDesc::new("live", PassKind::Graphics).write(out))
        .unwrap();
    graph.mark_output(out).unwrap();

    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[live]);
    assert_eq!(plan.resources(), &[out]);
    assert!(plan.dependencies().is_empty());
    assert!(plan.pass_position(dead_producer).is_none());
    assert!(plan.pass_position(dead_consumer).is_none());

    let mut side_effect_graph = RenderGraph::new();
    let data = resource(&mut side_effect_graph, "data", ResourceLifetime::Transient);
    let producer = side_effect_graph
        .add_pass(PassDesc::new("producer", PassKind::Compute).write(data))
        .unwrap();
    let side = side_effect_graph
        .add_pass(
            PassDesc::new("side", PassKind::Transfer)
                .read(data)
                .side_effect(),
        )
        .unwrap();
    let _unrelated = side_effect_graph.add_pass(get_unrelated_pass()).unwrap();
    let plan = side_effect_graph.compile().unwrap();
    assert_eq!(plan.passes(), &[producer, side]);
}

fn get_unrelated_pass() -> PassDesc {
    let mut graph = RenderGraph::new();
    let _ = resource(&mut graph, "unused", ResourceLifetime::Transient);
    PassDesc::new("unrelated", PassKind::Graphics)
}

#[test]
fn explicit_edges_control_tie_breaks_and_report_unknown_ids() {
    let mut graph = RenderGraph::new();
    let p0 = graph
        .add_pass(PassDesc::new("p0", PassKind::Graphics).side_effect())
        .unwrap();
    let p1 = graph
        .add_pass(PassDesc::new("p1", PassKind::Graphics).side_effect())
        .unwrap();
    let p2 = graph
        .add_pass(PassDesc::new("p2", PassKind::Graphics).side_effect())
        .unwrap();
    graph.add_explicit_dependency(p2, p0).unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[p1, p2, p0]);
    assert!(
        plan.dependencies()
            .contains(&resonate_render::graph::DependencyEdge {
                from: p2,
                to: p0,
                reason: DependencyReason::Explicit,
            })
    );

    assert!(matches!(
        graph.add_explicit_dependency(PassId(99), p0),
        Err(GraphError::UnknownPass(PassId(99)))
    ));
    assert!(matches!(
        graph.mark_output(resonate_render::graph::ResourceId(99)),
        Err(GraphError::UnknownResource(
            resonate_render::graph::ResourceId(99)
        ))
    ));
}

#[test]
fn validation_reports_missing_producers_outputs_cycles_and_duplicates() {
    let mut graph = RenderGraph::new();
    let transient = resource(&mut graph, "transient", ResourceLifetime::Transient);
    let external = resource(&mut graph, "external", ResourceLifetime::External);
    assert!(matches!(
        graph.create_resource(ResourceDesc::new(
            "transient",
            ResourceKind::Buffer,
            ResourceLifetime::Transient
        )),
        Err(GraphError::DuplicateResourceName(_))
    ));
    assert!(matches!(
        graph.create_resource(ResourceDesc::new(
            "",
            ResourceKind::Buffer,
            ResourceLifetime::Transient
        )),
        Err(GraphError::InvalidResource(_))
    ));
    let reader = graph
        .add_pass(
            PassDesc::new("reader", PassKind::Graphics)
                .read(transient)
                .side_effect(),
        )
        .unwrap();
    assert_eq!(
        graph.compile(),
        Err(GraphError::MissingProducer {
            pass: reader,
            resource: transient
        })
    );

    let external_reader = graph
        .add_pass(
            PassDesc::new("external_reader", PassKind::Graphics)
                .read(external)
                .side_effect(),
        )
        .unwrap();
    let _ = external_reader;
    let output_graph_plan = graph.compile();
    assert!(output_graph_plan.is_err());

    let mut missing_output = RenderGraph::new();
    let out = resource(&mut missing_output, "out", ResourceLifetime::External);
    missing_output.mark_output(out).unwrap();
    assert_eq!(
        missing_output.compile(),
        Err(GraphError::MissingOutputProducer(out))
    );

    let mut cycle = RenderGraph::new();
    let a = cycle
        .add_pass(PassDesc::new("a", PassKind::Graphics).side_effect())
        .unwrap();
    let b = cycle
        .add_pass(PassDesc::new("b", PassKind::Graphics).side_effect())
        .unwrap();
    cycle.add_explicit_dependency(a, b).unwrap();
    cycle.add_explicit_dependency(b, a).unwrap();
    assert_eq!(
        cycle.compile(),
        Err(GraphError::DependencyCycle(vec![a, b]))
    );
    assert!(matches!(cycle.add_explicit_dependency(a, a), Ok(())));
    assert_eq!(cycle.compile(), Err(GraphError::DependencyCycle(vec![a])));

    let mut duplicate_pass = RenderGraph::new();
    duplicate_pass
        .add_pass(PassDesc::new("same", PassKind::Graphics))
        .unwrap();
    assert!(matches!(
        duplicate_pass.add_pass(PassDesc::new("same", PassKind::Compute)),
        Err(GraphError::DuplicatePassName(_))
    ));
    assert!(matches!(
        duplicate_pass.add_pass(PassDesc::new("bad", PassKind::Graphics).read(transient)),
        Err(GraphError::UnknownResource(_))
    ));
    let dup_resource_pass = {
        let mut g = RenderGraph::new();
        let r = resource(&mut g, "r", ResourceLifetime::External);
        g.add_pass(PassDesc::new("dup", PassKind::Graphics).read(r).read(r))
    };
    assert!(matches!(dup_resource_pass, Err(GraphError::InvalidPass(_))));
}

#[test]
fn consumer_declared_before_producer_resolves_forward_producer() {
    let mut graph = RenderGraph::new();
    let r = resource(&mut graph, "r", ResourceLifetime::Transient);
    let consumer = graph
        .add_pass(
            PassDesc::new("consumer", PassKind::Graphics)
                .read(r)
                .side_effect(),
        )
        .unwrap();
    let producer = graph
        .add_pass(PassDesc::new("producer", PassKind::Graphics).write(r))
        .unwrap();
    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes(), &[producer, consumer]);
    assert!(
        plan.dependencies()
            .contains(&resonate_render::graph::DependencyEdge {
                from: producer,
                to: consumer,
                reason: DependencyReason::ReadAfterWrite { resource: r },
            })
    );
}
