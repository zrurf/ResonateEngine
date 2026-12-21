use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use resonate_render::graph::{
    AttachmentLoadOp, AttachmentStoreOp, DeviceCapabilities, EffectBuildContext, EffectDesc,
    EffectExpansionError, EffectExpansionRegistry, EffectRegistry, EffectSelectionOptions,
    EffectVariant, EffectVariantBuilder, GraphError, PassDesc, PassKind, PortContract,
    ProducerBuildContext, ProducerBuilder, ProducerRegistry, RenderGraph, ResourceAccess,
    ResourceDesc, ResourceId, ResourceLifetime, ResourceProducer, TextureFormat,
    VariantBuildOutput,
};

fn rgba16() -> PortContract {
    PortContract::texture([TextureFormat::Rgba16Float])
}

fn depth_contract() -> PortContract {
    PortContract::texture([TextureFormat::D32Float])
}

struct TestProducerBuilder {
    name: &'static str,
    dependency: Option<&'static str>,
    captured_dependency: Arc<Mutex<Option<ResourceId>>>,
    calls: Arc<AtomicUsize>,
}

impl ProducerBuilder for TestProducerBuilder {
    fn build(
        &self,
        graph: &mut RenderGraph,
        context: &ProducerBuildContext<'_>,
    ) -> Result<ResourceId, GraphError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let dependency = self.dependency.and_then(|port| context.input_port(port));
        *self.captured_dependency.lock().unwrap() = dependency;
        let contract = &context.producer.contract;
        let mut desc = ResourceDesc::new(self.name, contract.kind, ResourceLifetime::Transient)
            .with_formats(contract.formats.iter().copied())
            .with_sample_counts(contract.sample_counts.iter().copied());
        if let Some(size) = &contract.size {
            desc = desc.with_size(*size);
        }
        let resource = graph.create_resource(desc)?;
        let mut pass = PassDesc::new(
            format!("producer.{}", context.producer.id),
            PassKind::Graphics,
        )
        .write_with(resource, ResourceAccess::StorageWrite)
        .side_effect();
        if let Some(dependency) = dependency {
            pass = pass.read(dependency);
        }
        graph.add_pass(pass)?;
        Ok(resource)
    }
}

struct ProducerInputEffectBuilder {
    input_port: &'static str,
    output_name: &'static str,
    captured_input: Arc<Mutex<Option<ResourceId>>>,
}

impl EffectVariantBuilder for ProducerInputEffectBuilder {
    fn build(
        &self,
        graph: &mut RenderGraph,
        context: &EffectBuildContext<'_>,
    ) -> Result<VariantBuildOutput, GraphError> {
        let input = context.input_port(self.input_port);
        *self.captured_input.lock().unwrap() = input;
        let output = &context.outputs[0];
        let mut desc = ResourceDesc::new(
            self.output_name,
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
        .write_with(
            resource,
            ResourceAccess::ColorAttachmentWrite {
                load: AttachmentLoadOp::Clear,
                store: AttachmentStoreOp::Store,
            },
        )
        .side_effect();
        if let Some(input) = input {
            pass = pass.read(input);
        }
        graph.add_pass(pass)?;
        Ok(VariantBuildOutput::default().with_output(output.port.clone(), resource))
    }
}

struct UniqueBuilder;

impl EffectVariantBuilder for UniqueBuilder {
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
            .with_formats(contract.formats.iter().copied()),
        )?;
        Ok(VariantBuildOutput::default().with_output(context.outputs[0].port.clone(), resource))
    }
}

fn producer_builder(
    name: &'static str,
    dependency: Option<&'static str>,
) -> (
    TestProducerBuilder,
    Arc<Mutex<Option<ResourceId>>>,
    Arc<AtomicUsize>,
) {
    let captured = Arc::new(Mutex::new(None));
    let calls = Arc::new(AtomicUsize::new(0));
    (
        TestProducerBuilder {
            name,
            dependency,
            captured_dependency: Arc::clone(&captured),
            calls: Arc::clone(&calls),
        },
        captured,
        calls,
    )
}

#[test]
fn effect_expansion_injects_resolved_producers_and_reuses_bound_ports() {
    let color_contract = rgba16();
    let depth = depth_contract();
    let mut registry = ProducerRegistry::new();
    registry
        .register(ResourceProducer::new("depth", "Depth", depth.clone()))
        .unwrap();
    registry
        .register(
            ResourceProducer::new("lighting", "Lighting", color_contract.clone())
                .depend_port("Depth"),
        )
        .unwrap();

    let mut effects = EffectRegistry::new();
    effects
        .register(
            EffectDesc::new("Present", 1).with_variant(
                EffectVariant::new("main")
                    .require_input("Lighting", color_contract.clone())
                    .with_output("Color", color_contract.clone()),
            ),
        )
        .unwrap();
    effects
        .register(
            EffectDesc::new("Post", 1)
                .depends_on("Present")
                .with_variant(
                    EffectVariant::new("main")
                        .require_input("Depth", depth.clone())
                        .with_output("Final", color_contract.clone()),
                ),
        )
        .unwrap();
    let device = DeviceCapabilities::new();
    let selection = effects
        .select(["Post"], &device, EffectSelectionOptions::default())
        .unwrap();

    let mut builders = EffectExpansionRegistry::new();
    let (depth_builder, depth_dependency, depth_calls) = producer_builder("producer.depth", None);
    let (lighting_builder, lighting_dependency, lighting_calls) =
        producer_builder("producer.lighting", Some("Depth"));
    builders.register_producer("depth", depth_builder).unwrap();
    builders
        .register_producer("lighting", lighting_builder)
        .unwrap();
    let present_input = Arc::new(Mutex::new(None));
    let post_input = Arc::new(Mutex::new(None));
    builders
        .register(
            "Present",
            "main",
            ProducerInputEffectBuilder {
                input_port: "Lighting",
                output_name: "present.color",
                captured_input: Arc::clone(&present_input),
            },
        )
        .unwrap();
    builders
        .register(
            "Post",
            "main",
            ProducerInputEffectBuilder {
                input_port: "Depth",
                output_name: "post.final",
                captured_input: Arc::clone(&post_input),
            },
        )
        .unwrap();

    let mut graph = RenderGraph::new();
    let expansion = builders
        .expand_with_producers(&mut graph, &selection, &device, &registry)
        .unwrap();
    let depth_resource = graph.resource_id("producer.depth").unwrap();
    let lighting_resource = graph.resource_id("producer.lighting").unwrap();
    assert_eq!(*depth_dependency.lock().unwrap(), None);
    assert_eq!(*lighting_dependency.lock().unwrap(), Some(depth_resource));
    assert_eq!(*present_input.lock().unwrap(), Some(lighting_resource));
    assert_eq!(*post_input.lock().unwrap(), Some(depth_resource));
    assert_eq!(depth_calls.load(Ordering::SeqCst), 1);
    assert_eq!(lighting_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        expansion.port("Depth").unwrap().producer.as_deref(),
        Some("depth")
    );
    assert_eq!(
        expansion.port("Lighting").unwrap().producer.as_deref(),
        Some("lighting")
    );
    assert_eq!(
        expansion.port("Color").unwrap().producer.as_deref(),
        Some("Present:main")
    );
    assert_eq!(graph.compile().unwrap().passes().len(), 4);
}

#[test]
fn effect_expansion_reports_producer_errors_and_fallbacks() {
    let contract = rgba16();
    let mut registry = ProducerRegistry::new();
    registry
        .register(ResourceProducer::new(
            "missing-builder",
            "Lighting",
            contract.clone(),
        ))
        .unwrap();
    let mut effects = EffectRegistry::new();
    effects
        .register(
            EffectDesc::new("Fx", 1)
                .with_variant(
                    EffectVariant::new("broken")
                        .require_input("Lighting", contract.clone())
                        .with_output("Color", contract.clone()),
                )
                .with_variant(EffectVariant::new("plain").with_output("Color", contract)),
        )
        .unwrap();
    let device = DeviceCapabilities::new();
    let selection = effects
        .select(["Fx"], &device, EffectSelectionOptions::default())
        .unwrap();
    let mut builders = EffectExpansionRegistry::new();
    builders.register("Fx", "broken", UniqueBuilder).unwrap();
    builders.register("Fx", "plain", UniqueBuilder).unwrap();
    let mut graph = RenderGraph::new();
    assert!(matches!(
        builders.expand(&mut graph, &selection, &device),
        Err(EffectExpansionError::ProducerRegistryRequired { .. })
    ));
    assert!(matches!(
        builders.expand_with_producers(&mut graph, &selection, &device, &registry),
        Err(EffectExpansionError::MissingProducerBuilder { .. })
    ));
    let expanded = builders
        .expand_with_fallback_and_producers(
            &mut graph,
            &effects,
            &selection,
            &device,
            EffectSelectionOptions::default(),
            &registry,
        )
        .unwrap();
    assert_eq!(
        expanded.selection.selected[0].variant.as_deref(),
        Some("plain")
    );
    assert!(expanded.port("Lighting").is_none());
    assert!(graph.resource_id("Fx.plain").is_some());
    assert!(graph.resource_id("Fx.broken").is_none());

    let empty_registry = ProducerRegistry::new();
    let mut only_broken = EffectExpansionRegistry::new();
    only_broken.register("Fx", "broken", UniqueBuilder).unwrap();
    let mut untouched = RenderGraph::new();
    match only_broken
        .expand_with_producers(&mut untouched, &selection, &device, &empty_registry)
        .unwrap_err()
    {
        EffectExpansionError::ProducerResolution { source, .. } => {
            assert!(source.to_string().contains("Lighting"));
        }
        other => panic!("unexpected error {other:?}"),
    }
    assert_eq!(untouched.resource_id("Fx.broken"), None);

    let mut bad = EffectExpansionRegistry::new();
    let (first, _, _) = producer_builder("x", None);
    let (second, _, _) = producer_builder("y", None);
    assert!(matches!(
        bad.register_producer("", first),
        Err(EffectExpansionError::InvalidProducerBuilderKey { .. })
    ));
    bad.register_producer("p", producer_builder("x", None).0)
        .unwrap();
    assert!(matches!(
        bad.register_producer("p", second),
        Err(EffectExpansionError::DuplicateProducerBuilder { .. })
    ));
    assert!(bad.has_producer_builder("p"));
}
