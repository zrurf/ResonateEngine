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
    assert_eq!(plan.sample_counts().len(), graph_resources(&graph));
    assert_eq!(plan.resource_sample_count(base), Some(1));
    assert_eq!(plan.resource_sample_count(buffer), Some(1));
    assert_eq!(plan.resource_sample_count(ResourceId(99)), None);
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

#[test]
fn resolution_records_selected_sample_counts_for_textures() {
    let mut graph = RenderGraph::new();
    let multisample = graph
        .create_resource(
            ResourceDesc::new("msaa", ResourceKind::Texture2D, ResourceLifetime::Transient)
                .with_size(SizeExpr::ViewportScale {
                    numerator: 1,
                    denominator: 1,
                })
                .with_sample_counts([4, 1]),
        )
        .unwrap();
    let defaulted = texture(
        &mut graph,
        "defaulted",
        SizeExpr::ViewportScale {
            numerator: 1,
            denominator: 1,
        },
    );
    let buffer = graph
        .create_resource(
            ResourceDesc::new("buffer", ResourceKind::Buffer, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedBytes(64)),
        )
        .unwrap();

    let plan = graph
        .resolve(ViewportExtent {
            width: 8,
            height: 8,
        })
        .unwrap();
    assert_eq!(plan.resource_sample_count(multisample), Some(4));
    assert_eq!(plan.resource_sample_count(defaulted), Some(1));
    assert_eq!(plan.resource_sample_count(buffer), Some(1));
    assert_eq!(plan.sample_counts().len(), 3);
    assert_eq!(plan.resource_sample_count(ResourceId(99)), None);
}

#[test]
fn resolution_records_selected_texture_formats() {
    use resonate_rhi::TextureFormat;

    let mut graph = RenderGraph::new();
    let selected = graph
        .create_resource(
            ResourceDesc::new(
                "selected",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba16Float, TextureFormat::Rgba8Unorm]),
        )
        .unwrap();
    let unformatted = graph
        .create_resource(
            ResourceDesc::new(
                "unformatted",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            }),
        )
        .unwrap();
    let buffer = graph
        .create_resource(
            ResourceDesc::new("buffer", ResourceKind::Buffer, ResourceLifetime::Transient)
                .with_size(SizeExpr::FixedBytes(64)),
        )
        .unwrap();
    let plan = graph
        .resolve(ViewportExtent {
            width: 16,
            height: 16,
        })
        .unwrap();
    assert_eq!(
        plan.resource_format(selected),
        Some(TextureFormat::Rgba16Float)
    );
    assert_eq!(plan.resource_format(unformatted), None);
    assert_eq!(plan.resource_format(buffer), None);
    assert_eq!(plan.resource_format(ResourceId(99)), None);
    assert_eq!(plan.formats(), &[(selected, TextureFormat::Rgba16Float)]);
}

#[test]
fn resolution_with_caps_filters_formats_and_sample_counts() {
    use resonate_render::graph::{
        AttachmentLoadOp, AttachmentStoreOp, PassDesc, PassKind, ResourceAccess,
    };
    use resonate_rhi::{DeviceCaps, SampleCounts, TextureFormat};

    let mut graph = RenderGraph::new();
    let color = graph
        .create_resource(
            ResourceDesc::new(
                "scene.color",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_size(SizeExpr::FixedExtent {
                width: 16,
                height: 16,
                depth: 1,
            })
            .with_formats([TextureFormat::Rgba16Float, TextureFormat::Rgba8Unorm])
            .with_sample_counts([4, 2, 1]),
        )
        .unwrap();
    graph
        .add_pass(
            PassDesc::new("scene", PassKind::Graphics)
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
    let viewport = ViewportExtent {
        width: 16,
        height: 16,
    };
    let uncapped = graph.resolve(viewport).unwrap();
    assert_eq!(
        uncapped.resource_format(color),
        Some(TextureFormat::Rgba16Float)
    );
    assert_eq!(uncapped.resource_sample_count(color), Some(4));

    let mut caps = DeviceCaps::null();
    let mut features = caps.format_features.get(TextureFormat::Rgba16Float);
    features.sample_counts = SampleCounts::ONE | SampleCounts::TWO;
    caps.format_features
        .set(TextureFormat::Rgba16Float, features);
    let capped_sample = graph.resolve_with_caps(viewport, &caps).unwrap();
    assert_eq!(
        capped_sample.resource_format(color),
        Some(TextureFormat::Rgba16Float)
    );
    assert_eq!(capped_sample.resource_sample_count(color), Some(2));

    let mut features = caps.format_features.get(TextureFormat::Rgba16Float);
    features.color_attachment = false;
    caps.format_features
        .set(TextureFormat::Rgba16Float, features);
    let fallback_format = graph.resolve_with_caps(viewport, &caps).unwrap();
    assert_eq!(
        fallback_format.resource_format(color),
        Some(TextureFormat::Rgba8Unorm)
    );
    assert_eq!(fallback_format.resource_sample_count(color), Some(4));

    for format in [TextureFormat::Rgba16Float, TextureFormat::Rgba8Unorm] {
        let mut features = caps.format_features.get(format);
        features.color_attachment = false;
        caps.format_features.set(format, features);
    }
    assert!(matches!(
        graph.resolve_with_caps(viewport, &caps),
        Err(GraphError::InvalidResolution(message)) if message.contains("scene.color")
    ));
}
