use std::sync::{Arc, Mutex};

use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, DeviceCapabilities, EffectBuildContext, EffectDesc,
    EffectExpansionError, EffectExpansionRegistry, EffectOutput, EffectRegistry,
    EffectSelectionOptions, EffectVariant, EffectVariantBuilder, GraphError, PassDesc, PassKind,
    PortContract, RenderGraph, ResourceAccess, ResourceDesc, ResourceId, ResourceKind,
    ResourceLifetime, SelectedEffect, SizeExpr, TextureFormat, VariantBuildOutput,
};

struct SurfacePassBuilder {
    resource_name: String,
    write_access: ResourceAccess,
    input_port: Option<&'static str>,
    captured_input: Arc<Mutex<Option<ResourceId>>>,
}

impl EffectVariantBuilder for SurfacePassBuilder {
    fn build(
        &self,
        graph: &mut RenderGraph,
        context: &EffectBuildContext<'_>,
    ) -> Result<VariantBuildOutput, GraphError> {
        let input = self.input_port.and_then(|port| context.input_port(port));
        *self.captured_input.lock().unwrap() = input;
        let output = &context.outputs[0];
        let mut desc = ResourceDesc::new(
            &self.resource_name,
            output.contract.kind,
            ResourceLifetime::Transient,
        )
        .with_formats(output.contract.formats.iter().copied())
        .with_sample_counts(output.contract.sample_counts.iter().copied());
        if let Some(size) = &output.contract.size {
            desc = desc.with_size(*size);
        }
        let resource = graph.create_resource(desc)?;
        let mut pass = PassDesc::new(
            format!("{}.{}", context.effect, context.variant),
            PassKind::Graphics,
        )
        .write_with(resource, self.write_access)
        .side_effect();
        if let Some(input) = input {
            pass = pass.read(input);
        }
        graph.add_pass(pass)?;
        Ok(VariantBuildOutput::default().with_output(output.port.clone(), resource))
    }
}

struct FixedBuilder {
    result: Result<VariantBuildOutput, GraphError>,
}

impl EffectVariantBuilder for FixedBuilder {
    fn build(
        &self,
        _graph: &mut RenderGraph,
        _context: &EffectBuildContext<'_>,
    ) -> Result<VariantBuildOutput, GraphError> {
        self.result.clone()
    }
}

struct UniqueResourceBuilder;

impl EffectVariantBuilder for UniqueResourceBuilder {
    fn build(
        &self,
        graph: &mut RenderGraph,
        context: &EffectBuildContext<'_>,
    ) -> Result<VariantBuildOutput, GraphError> {
        let contract = &context.outputs[0].contract;
        let resource = graph.create_resource(
            ResourceDesc::new(
                format!("{}.{}", context.effect, context.variant),
                contract.kind,
                ResourceLifetime::Transient,
            )
            .with_formats(contract.formats.iter().copied())
            .with_sample_counts(contract.sample_counts.iter().copied()),
        )?;
        Ok(VariantBuildOutput::default().with_output(context.outputs[0].port.clone(), resource))
    }
}

struct MissingFormatBuilder;

impl EffectVariantBuilder for MissingFormatBuilder {
    fn build(
        &self,
        graph: &mut RenderGraph,
        context: &EffectBuildContext<'_>,
    ) -> Result<VariantBuildOutput, GraphError> {
        let resource = graph.create_resource(ResourceDesc::new(
            "missing-format",
            ResourceKind::Texture2D,
            ResourceLifetime::Transient,
        ))?;
        Ok(VariantBuildOutput::default().with_output(context.outputs[0].port.clone(), resource))
    }
}

struct PartialFailureBuilder;

impl EffectVariantBuilder for PartialFailureBuilder {
    fn build(
        &self,
        graph: &mut RenderGraph,
        _context: &EffectBuildContext<'_>,
    ) -> Result<VariantBuildOutput, GraphError> {
        graph.create_resource(ResourceDesc::new(
            "partial",
            ResourceKind::Texture2D,
            ResourceLifetime::Transient,
        ))?;
        Err(GraphError::InvalidResource(
            "failed after mutation".to_string(),
        ))
    }
}

struct WrongContractBuilder;

impl EffectVariantBuilder for WrongContractBuilder {
    fn build(
        &self,
        graph: &mut RenderGraph,
        context: &EffectBuildContext<'_>,
    ) -> Result<VariantBuildOutput, GraphError> {
        let resource = graph.create_resource(
            ResourceDesc::new(
                "wrong",
                ResourceKind::Texture2D,
                ResourceLifetime::Transient,
            )
            .with_formats([TextureFormat::Rgba8Unorm]),
        )?;
        Ok(VariantBuildOutput::default().with_output(context.outputs[0].port.clone(), resource))
    }
}

fn rgba16_contract() -> PortContract {
    PortContract::texture([TextureFormat::Rgba16Float])
}

#[test]
fn effect_expansion_builds_dependent_subgraphs_and_rebinds_output_ports() {
    let contract = rgba16_contract();
    let mut effects = EffectRegistry::new();
    effects
        .register(EffectDesc::new("Geometry", 1).with_variant(
            EffectVariant::new("forward").with_output("SceneColor", contract.clone()),
        ))
        .unwrap();
    effects
        .register(
            EffectDesc::new("Post", 1)
                .depends_on("Geometry")
                .with_variant(
                    EffectVariant::new("tonemap").with_output("SceneColor", contract.clone()),
                ),
        )
        .unwrap();
    let device = DeviceCapabilities::new();
    let selection = effects
        .select(["Post"], &device, EffectSelectionOptions::default())
        .unwrap();
    assert_eq!(
        selection
            .selected()
            .iter()
            .map(|selected| selected.effect.as_str())
            .collect::<Vec<_>>(),
        ["Geometry", "Post"]
    );

    let geometry_input = Arc::new(Mutex::new(None));
    let post_input = Arc::new(Mutex::new(None));
    let mut builders = EffectExpansionRegistry::new();
    builders
        .register(
            "Geometry",
            "forward",
            SurfacePassBuilder {
                resource_name: "geo.scene-color".to_string(),
                write_access: ResourceAccess::ColorAttachmentWrite {
                    load: AttachmentLoadOp::Clear,
                    store: AttachmentStoreOp::Store,
                },
                input_port: None,
                captured_input: Arc::clone(&geometry_input),
            },
        )
        .unwrap();
    builders
        .register(
            "Post",
            "tonemap",
            SurfacePassBuilder {
                resource_name: "post.scene-color".to_string(),
                write_access: ResourceAccess::ColorAttachmentWrite {
                    load: AttachmentLoadOp::Load,
                    store: AttachmentStoreOp::Store,
                },
                input_port: Some("SceneColor"),
                captured_input: Arc::clone(&post_input),
            },
        )
        .unwrap();
    let mut graph = RenderGraph::new();
    let expansion = builders.expand(&mut graph, &selection, &device).unwrap();
    assert_eq!(*geometry_input.lock().unwrap(), None);
    let geometry_resource = graph.resource_id("geo.scene-color").unwrap();
    assert_eq!(*post_input.lock().unwrap(), Some(geometry_resource));
    let bound = expansion.port("SceneColor").unwrap();
    assert_eq!(
        graph.resource(bound.resource).unwrap().name,
        "post.scene-color"
    );
    assert_ne!(bound.resource, geometry_resource);
    assert_eq!(bound.producer.as_deref(), Some("Post:tonemap"));
    assert_eq!(bound.contract, contract);
    let plan = graph.compile().unwrap();
    assert_eq!(plan.passes().len(), 2);
}

#[test]
fn disabled_optional_effect_creates_external_default_output_resources() {
    let contract = rgba16_contract().with_size(SizeExpr::ViewportScale {
        numerator: 1,
        denominator: 1,
    });
    let mut effects = EffectRegistry::new();
    effects
        .register(
            EffectDesc::new("OptionalGi", 1).optional().with_variant(
                EffectVariant::new("rt")
                    .require_capability("raytracing")
                    .with_output("GI", contract.clone()),
            ),
        )
        .unwrap();
    let device = DeviceCapabilities::new();
    let selection = effects
        .select(["OptionalGi"], &device, EffectSelectionOptions::default())
        .unwrap();
    assert!(selection.selected()[0].disabled);
    assert_eq!(selection.selected()[0].variant, None);

    let builders = EffectExpansionRegistry::new();
    let mut graph = RenderGraph::new();
    let expansion = builders.expand(&mut graph, &selection, &device).unwrap();
    let bound = expansion.port("GI").unwrap();
    assert_eq!(bound.producer, None);
    assert_eq!(bound.contract, contract);
    let desc = graph.resource(bound.resource).unwrap();
    assert_eq!(desc.lifetime, ResourceLifetime::External);
    assert_eq!(desc.kind, ResourceKind::Texture2D);
    assert_eq!(desc.formats, vec![TextureFormat::Rgba16Float]);
    assert_eq!(desc.sample_counts, vec![1]);
    assert_eq!(desc.owner.as_deref(), Some("OptionalGi"));
    assert_eq!(
        desc.size,
        SizeExpr::ViewportScale {
            numerator: 1,
            denominator: 1,
        }
    );
}

#[test]
fn effect_expansion_validates_builder_registration_and_outputs() {
    let contract = rgba16_contract();
    let mut effects = EffectRegistry::new();
    effects
        .register(
            EffectDesc::new("Fx", 1)
                .with_variant(EffectVariant::new("v").with_output("Color", contract.clone())),
        )
        .unwrap();
    let device = DeviceCapabilities::new();
    let selection = effects
        .select(["Fx"], &device, EffectSelectionOptions::default())
        .unwrap();
    let mut graph = RenderGraph::new();
    let empty = EffectExpansionRegistry::new();
    assert!(matches!(
        empty.expand(&mut graph, &selection, &device),
        Err(EffectExpansionError::MissingVariantBuilder { .. })
    ));

    let mut builders = EffectExpansionRegistry::new();
    assert!(matches!(
        builders.register(
            "",
            "v",
            FixedBuilder {
                result: Ok(VariantBuildOutput::default())
            }
        ),
        Err(EffectExpansionError::InvalidBuilderKey { .. })
    ));
    builders
        .register(
            "Fx",
            "v",
            FixedBuilder {
                result: Ok(VariantBuildOutput::default()),
            },
        )
        .unwrap();
    assert!(matches!(
        builders.register(
            "Fx",
            "v",
            FixedBuilder {
                result: Ok(VariantBuildOutput::default())
            }
        ),
        Err(EffectExpansionError::DuplicateVariantBuilder { .. })
    ));
    assert!(matches!(
        builders.expand(&mut graph, &selection, &device),
        Err(EffectExpansionError::MissingOutputPort { .. })
    ));

    let mut wrong_port = EffectExpansionRegistry::new();
    wrong_port
        .register(
            "Fx",
            "v",
            FixedBuilder {
                result: Ok(VariantBuildOutput::default().with_output("Other", ResourceId(0))),
            },
        )
        .unwrap();
    assert!(matches!(
        wrong_port.expand(&mut graph, &selection, &device),
        Err(EffectExpansionError::UndeclaredOutputPort { .. })
    ));

    let mut unknown_resource = EffectExpansionRegistry::new();
    unknown_resource
        .register(
            "Fx",
            "v",
            FixedBuilder {
                result: Ok(VariantBuildOutput::default().with_output("Color", ResourceId(42))),
            },
        )
        .unwrap();
    assert!(matches!(
        unknown_resource.expand(&mut graph, &selection, &device),
        Err(EffectExpansionError::UnknownOutputResource { .. })
    ));

    let mut mismatch = EffectExpansionRegistry::new();
    mismatch.register("Fx", "v", WrongContractBuilder).unwrap();
    assert!(matches!(
        mismatch.expand(&mut graph, &selection, &device),
        Err(EffectExpansionError::OutputContractMismatch { .. })
    ));

    let mut missing_format = EffectExpansionRegistry::new();
    missing_format
        .register("Fx", "v", MissingFormatBuilder)
        .unwrap();
    assert!(matches!(
        missing_format.expand(&mut graph, &selection, &device),
        Err(EffectExpansionError::OutputContractMismatch { .. })
    ));

    let mut rollback = EffectExpansionRegistry::new();
    rollback.register("Fx", "v", PartialFailureBuilder).unwrap();
    assert!(matches!(
        rollback.expand(&mut graph, &selection, &device),
        Err(EffectExpansionError::GraphBuild { .. })
    ));
    assert!(graph.resource_id("partial").is_none());
    graph
        .create_resource(ResourceDesc::new(
            "partial",
            ResourceKind::Texture2D,
            ResourceLifetime::Transient,
        ))
        .expect("failed expansion must not leave partially added resources");

    let mut graph_error = EffectExpansionRegistry::new();
    graph_error
        .register(
            "Fx",
            "v",
            FixedBuilder {
                result: Err(GraphError::InvalidResource("broken".to_string())),
            },
        )
        .unwrap();
    assert!(matches!(
        graph_error.expand(&mut graph, &selection, &device),
        Err(EffectExpansionError::GraphBuild {
            source: GraphError::InvalidResource(_),
            ..
        })
    ));
}

#[test]
fn effect_expansion_rejects_duplicate_selected_effects_and_contract_conflicts() {
    let contract = rgba16_contract();
    let mut effects = EffectRegistry::new();
    effects
        .register(
            EffectDesc::new("Fx", 1)
                .with_variant(EffectVariant::new("v").with_output("Color", contract.clone())),
        )
        .unwrap();
    let device = DeviceCapabilities::new();
    let selection = effects
        .select(["Fx"], &device, EffectSelectionOptions::default())
        .unwrap();
    let mut duplicated = selection.clone();
    duplicated.selected.push(selection.selected[0].clone());
    let mut builders = EffectExpansionRegistry::new();
    builders.register("Fx", "v", UniqueResourceBuilder).unwrap();
    let mut graph = RenderGraph::new();
    assert!(matches!(
        builders.expand(&mut graph, &duplicated, &device),
        Err(EffectExpansionError::DuplicateSelectedEffect { .. })
    ));

    let mut manual = selection.clone();
    manual.selected.push(SelectedEffect {
        effect: "B".to_string(),
        version: 1,
        variant: Some("v".to_string()),
        disabled: false,
        cost: 0,
        inputs: Vec::new(),
        outputs: vec![EffectOutput {
            port: "Color".to_string(),
            contract: PortContract::texture([TextureFormat::Rgba8Unorm]),
        }],
    });
    builders.register("B", "v", UniqueResourceBuilder).unwrap();
    let mut conflict_graph = RenderGraph::new();
    assert!(matches!(
        builders.expand(&mut conflict_graph, &manual, &device),
        Err(EffectExpansionError::PortContractConflict { .. })
    ));
}

#[test]
fn effect_expansion_fallback_tries_later_variants_and_optional_disabled_path() {
    let contract = rgba16_contract();
    let mut effects = EffectRegistry::new();
    effects
        .register(
            EffectDesc::new("Fx", 1)
                .with_variant(
                    EffectVariant::new("missing")
                        .with_cost(3)
                        .with_output("Color", contract.clone()),
                )
                .with_variant(
                    EffectVariant::new("failing")
                        .with_cost(2)
                        .with_output("Color", contract.clone()),
                )
                .with_variant(
                    EffectVariant::new("backup")
                        .with_cost(1)
                        .with_output("Color", contract.clone()),
                ),
        )
        .unwrap();
    effects
        .register(
            EffectDesc::new("Optional", 1).optional().with_variant(
                EffectVariant::new("only")
                    .with_cost(4)
                    .with_output("Color", contract.clone()),
            ),
        )
        .unwrap();
    let device = DeviceCapabilities::new();
    let options = EffectSelectionOptions {
        quality: resonate_render::graph::QualityTier::Medium,
        cost_budget: Some(10),
    };
    let selection = effects
        .select(["Fx", "Optional"], &device, options)
        .unwrap();
    assert_eq!(selection.selected()[0].variant.as_deref(), Some("missing"));
    assert_eq!(selection.selected()[1].variant.as_deref(), Some("only"));

    let mut builders = EffectExpansionRegistry::new();
    builders
        .register(
            "Fx",
            "failing",
            FixedBuilder {
                result: Err(GraphError::InvalidResource("variant failed".to_string())),
            },
        )
        .unwrap();
    builders
        .register("Fx", "backup", UniqueResourceBuilder)
        .unwrap();
    builders
        .register(
            "Optional",
            "only",
            FixedBuilder {
                result: Err(GraphError::InvalidResource("optional failed".to_string())),
            },
        )
        .unwrap();
    let mut graph = RenderGraph::new();
    let expanded = builders
        .expand_with_fallback(&mut graph, &effects, &selection, &device, options)
        .unwrap();
    assert_eq!(expanded.selection.selected.len(), 2);
    assert_eq!(
        expanded.selection.selected[0].variant.as_deref(),
        Some("backup")
    );
    assert_eq!(expanded.selection.selected[0].cost, 1);
    assert_eq!(expanded.selection.selected[1].variant, None);
    assert!(expanded.selection.selected[1].disabled);
    assert_eq!(expanded.selection.selected[1].cost, 0);
    assert_eq!(expanded.selection.remaining_budget, Some(9));
    let bound = expanded.port("Color").unwrap();
    assert_eq!(bound.producer, None);
    // Optional's disabled default is an External resource and overwrites the shared port.
    let desc = graph.resource(bound.resource).unwrap();
    assert_eq!(desc.lifetime, ResourceLifetime::External);
    assert!(graph.resource_id("Fx.backup").is_some());
    assert!(graph.resource_id("partial").is_none());
}

#[test]
fn effect_expansion_fallback_reports_reasons_and_leaves_graph_unchanged() {
    let contract = rgba16_contract();
    let mut effects = EffectRegistry::new();
    effects
        .register(
            EffectDesc::new("Fx", 1)
                .with_variant(EffectVariant::new("only").with_output("Color", contract)),
        )
        .unwrap();
    let device = DeviceCapabilities::new();
    let options = EffectSelectionOptions::default();
    let selection = effects.select(["Fx"], &device, options).unwrap();
    let mut builders = EffectExpansionRegistry::new();
    builders
        .register(
            "Fx",
            "only",
            FixedBuilder {
                result: Err(GraphError::InvalidResource("broken".to_string())),
            },
        )
        .unwrap();
    let mut graph = RenderGraph::new();
    let error = builders
        .expand_with_fallback(&mut graph, &effects, &selection, &device, options)
        .unwrap_err();
    match error {
        EffectExpansionError::NoFallbackVariant { effect, reasons } => {
            assert_eq!(effect, "Fx");
            assert!(reasons.iter().any(|reason| reason.contains("only")));
        }
        other => panic!("unexpected error {other:?}"),
    }
    assert!(graph.resource_id("Fx").is_none());
}

#[test]
fn effect_expansion_fallback_reconsiders_earlier_variants_after_budget_release() {
    let contract = rgba16_contract();
    let mut effects = EffectRegistry::new();
    effects
        .register(
            EffectDesc::new("A", 1)
                .with_variant(
                    EffectVariant::new("costly")
                        .with_cost(5)
                        .with_output("Color", contract.clone()),
                )
                .with_variant(
                    EffectVariant::new("cheap")
                        .with_cost(1)
                        .with_output("Color", contract.clone()),
                ),
        )
        .unwrap();
    effects
        .register(
            EffectDesc::new("B", 1)
                .with_variant(
                    EffectVariant::new("big")
                        .with_cost(4)
                        .with_output("Color", contract.clone()),
                )
                .with_variant(
                    EffectVariant::new("small")
                        .with_cost(1)
                        .with_output("Color", contract),
                ),
        )
        .unwrap();
    let device = DeviceCapabilities::new();
    let options = EffectSelectionOptions {
        quality: resonate_render::graph::QualityTier::Medium,
        cost_budget: Some(6),
    };
    let selection = effects.select(["A", "B"], &device, options).unwrap();
    assert_eq!(selection.selected[0].variant.as_deref(), Some("costly"));
    assert_eq!(selection.selected[1].variant.as_deref(), Some("small"));

    let mut builders = EffectExpansionRegistry::new();
    builders
        .register(
            "A",
            "costly",
            FixedBuilder {
                result: Err(GraphError::InvalidResource("costly failed".to_string())),
            },
        )
        .unwrap();
    builders
        .register("A", "cheap", UniqueResourceBuilder)
        .unwrap();
    builders
        .register("B", "big", UniqueResourceBuilder)
        .unwrap();
    builders
        .register("B", "small", UniqueResourceBuilder)
        .unwrap();
    let mut graph = RenderGraph::new();
    let expanded = builders
        .expand_with_fallback(&mut graph, &effects, &selection, &device, options)
        .unwrap();
    assert_eq!(
        expanded.selection.selected[0].variant.as_deref(),
        Some("cheap")
    );
    assert_eq!(
        expanded.selection.selected[1].variant.as_deref(),
        Some("big")
    );
    assert_eq!(expanded.selection.remaining_budget, Some(1));
    assert!(graph.resource_id("B.big").is_some());
    assert!(graph.resource_id("B.small").is_none());
}
