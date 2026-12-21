use resonate_render::graph::{
    Extent, GraphError, RenderGraph, ResourceDesc, ResourceId, ResourceKind, ResourceLifetime,
    ResourceSize, SizeExpr, ViewportExtent,
};

fn texture(graph: &mut RenderGraph, name: &str, size: SizeExpr) -> ResourceId {
    graph
        .create_resource(
            ResourceDesc::new(name, ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_size(size),
        )
        .unwrap()
}

#[test]
fn resolution_evaluates_viewport_fixed_relative_and_buffer_sizes() {
    let mut graph = RenderGraph::new();
    let base = texture(
        &mut graph,
        "base",
        SizeExpr::FixedExtent {
            width: 100,
            height: 50,
            depth: 1,
        },
    );
    let half = texture(
        &mut graph,
        "half",
        SizeExpr::RelativeExtent {
            base,
            numerator: 1,
            denominator: 2,
        },
    );
    let scaled = texture(
        &mut graph,
        "scaled",
        SizeExpr::ViewportScale {
            numerator: 1,
            denominator: 2,
        },
    );
    let upscaled = texture(
        &mut graph,
        "upscaled",
        SizeExpr::ViewportScale {
            numerator: 3,
            denominator: 2,
        },
    );
    let volume = texture(
        &mut graph,
        "volume",
        SizeExpr::FixedExtent {
            width: 32,
            height: 32,
            depth: 4,
        },
    );
    let relative_volume = texture(
        &mut graph,
        "relative-volume",
        SizeExpr::RelativeExtent {
            base: volume,
            numerator: 1,
            denominator: 2,
        },
    );
    let buffer = graph
        .create_resource(
            ResourceDesc::new("buffer", ResourceKind::Buffer, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedBytes(4096)),
        )
        .unwrap();
    let unspecified = graph
        .create_resource(ResourceDesc::new(
            "unspecified",
            ResourceKind::Texture2D,
            ResourceLifetime::Transient,
        ))
        .unwrap();
    let relative_unspecified = texture(
        &mut graph,
        "relative-unspecified",
        SizeExpr::RelativeExtent {
            base: unspecified,
            numerator: 1,
            denominator: 2,
        },
    );

    let viewport = ViewportExtent {
        width: 65,
        height: 33,
    };
    let plan = graph.resolve(viewport).unwrap();
    assert_eq!(plan.viewport(), viewport);
    assert_eq!(
        plan.texture_extent(base),
        Some(Extent {
            width: 100,
            height: 50,
            depth: 1,
        })
    );
    assert_eq!(
        plan.texture_extent(half),
        Some(Extent {
            width: 50,
            height: 25,
            depth: 1,
        })
    );
    assert_eq!(
        plan.texture_extent(scaled),
        Some(Extent {
            width: 33,
            height: 17,
            depth: 1,
        })
    );
    assert_eq!(
        plan.texture_extent(upscaled),
        Some(Extent {
            width: 98,
            height: 50,
            depth: 1,
        })
    );
    assert_eq!(
        plan.texture_extent(relative_volume),
        Some(Extent {
            width: 16,
            height: 16,
            depth: 4,
        })
    );
    assert_eq!(
        plan.resource_size(buffer),
        Some(ResourceSize::BufferBytes(4096))
    );
    assert_eq!(plan.texture_extent(buffer), None);
    assert_eq!(
        plan.resource_size(unspecified),
        Some(ResourceSize::Unspecified)
    );
    assert_eq!(
        plan.resource_size(relative_unspecified),
        Some(ResourceSize::Unspecified)
    );
    assert_eq!(plan.resources().len(), graph_resources(&graph));
    assert_eq!(plan.resource_size(ResourceId(99)), None);

    let tiny = graph
        .resolve(ViewportExtent {
            width: 1,
            height: 1,
        })
        .unwrap();
    assert_eq!(
        tiny.texture_extent(scaled),
        Some(Extent {
            width: 1,
            height: 1,
            depth: 1,
        })
    );
    assert_eq!(
        tiny.texture_extent(upscaled),
        Some(Extent {
            width: 2,
            height: 2,
            depth: 1,
        })
    );

    assert!(matches!(
        graph.resolve(ViewportExtent {
            width: 0,
            height: 10,
        }),
        Err(GraphError::InvalidResolution(_))
    ));
    assert!(matches!(
        graph.resolve(ViewportExtent {
            width: u32::MAX,
            height: 1,
        }),
        Err(GraphError::InvalidResolution(_))
    ));
}

fn graph_resources(graph: &RenderGraph) -> usize {
    // Resource ids are dense; verify the printed count agrees with the highest id.
    graph
        .resource(ResourceId(0))
        .map(|_| {
            let mut count = 0;
            while graph.resource(ResourceId(count as u32)).is_some() {
                count += 1;
            }
            count
        })
        .unwrap_or(0)
}
