//! Expansion of selected Effects into RenderGraph resources and passes.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::graph::effect::{
    DeviceCapabilities, EffectOutput, EffectRegistry, EffectSelectionOptions, EffectSelectionPlan,
    PortContract, SelectedEffect, variant_rejection_reason,
};
use crate::graph::producer::{
    ProducerRegistry, ProducerResolutionError, ProducerSelectionOptions, ResolvedProducer,
};
use crate::graph::{GraphError, RenderGraph, ResourceDesc, ResourceId, ResourceLifetime};

/// Bound semantic port available to an Effect variant builder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundPort {
    pub resource: ResourceId,
    pub contract: PortContract,
    pub producer: Option<String>,
}

/// Context passed to a variant subgraph builder.
#[derive(Debug)]
pub struct EffectBuildContext<'a> {
    pub effect: &'a str,
    pub variant: &'a str,
    pub outputs: &'a [EffectOutput],
    /// Semantic ports available before this Effect is expanded.
    pub ports: &'a BTreeMap<String, BoundPort>,
    pub device: &'a DeviceCapabilities,
}

impl EffectBuildContext<'_> {
    pub fn input_port(&self, port: &str) -> Option<ResourceId> {
        self.ports.get(port).map(|bound| bound.resource)
    }
}

/// Outputs returned by a variant subgraph builder, mapping each declared port
/// name to the resource it produced or updated.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VariantBuildOutput {
    pub outputs: BTreeMap<String, ResourceId>,
}

impl VariantBuildOutput {
    pub fn new(outputs: impl IntoIterator<Item = (String, ResourceId)>) -> Self {
        Self {
            outputs: outputs.into_iter().collect(),
        }
    }

    pub fn with_output(mut self, port: impl Into<String>, resource: ResourceId) -> Self {
        self.outputs.insert(port.into(), resource);
        self
    }
}

/// Implementation hook that adds a variant's resources and passes to a graph.
pub trait EffectVariantBuilder {
    fn build(
        &self,
        graph: &mut RenderGraph,
        context: &EffectBuildContext<'_>,
    ) -> Result<VariantBuildOutput, GraphError>;
}

/// Context passed to a Producer Registry resource builder. Dependencies and
/// already-bound semantic ports are available through `input_port`.
#[derive(Debug)]
pub struct ProducerBuildContext<'a> {
    pub producer: &'a ResolvedProducer,
    pub ports: &'a BTreeMap<String, BoundPort>,
    pub device: &'a DeviceCapabilities,
}

impl ProducerBuildContext<'_> {
    pub fn input_port(&self, port: &str) -> Option<ResourceId> {
        self.ports.get(port).map(|bound| bound.resource)
    }
}

/// Implementation hook that materializes one selected resource producer in a
/// graph and returns the resource bound to its semantic output port.
pub trait ProducerBuilder {
    fn build(
        &self,
        graph: &mut RenderGraph,
        context: &ProducerBuildContext<'_>,
    ) -> Result<ResourceId, GraphError>;
}

/// Registered variant and producer builders.
#[derive(Default)]
pub struct EffectExpansionRegistry {
    builders: BTreeMap<(String, String), Box<dyn EffectVariantBuilder>>,
    producer_builders: BTreeMap<String, Box<dyn ProducerBuilder>>,
}

impl std::fmt::Debug for EffectExpansionRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EffectExpansionRegistry")
            .field("builder_count", &self.builders.len())
            .field("producer_builder_count", &self.producer_builders.len())
            .finish()
    }
}

impl EffectExpansionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        effect: impl Into<String>,
        variant: impl Into<String>,
        builder: impl EffectVariantBuilder + 'static,
    ) -> Result<(), EffectExpansionError> {
        let effect = effect.into();
        let variant = variant.into();
        if effect.trim().is_empty() || variant.trim().is_empty() {
            return Err(EffectExpansionError::InvalidBuilderKey { effect, variant });
        }
        let key = (effect.clone(), variant.clone());
        if self.builders.contains_key(&key) {
            return Err(EffectExpansionError::DuplicateVariantBuilder { effect, variant });
        }
        self.builders.insert(key, Box::new(builder));
        Ok(())
    }

    pub fn has_builder(&self, effect: &str, variant: &str) -> bool {
        self.builders
            .contains_key(&(effect.to_string(), variant.to_string()))
    }

    /// Register the graph builder for a resource producer ID declared in a
    /// [`ProducerRegistry`].
    pub fn register_producer(
        &mut self,
        producer: impl Into<String>,
        builder: impl ProducerBuilder + 'static,
    ) -> Result<(), EffectExpansionError> {
        let producer = producer.into();
        if producer.trim().is_empty() {
            return Err(EffectExpansionError::InvalidProducerBuilderKey { producer });
        }
        if self.producer_builders.contains_key(&producer) {
            return Err(EffectExpansionError::DuplicateProducerBuilder { producer });
        }
        self.producer_builders.insert(producer, Box::new(builder));
        Ok(())
    }

    pub fn has_producer_builder(&self, producer: &str) -> bool {
        self.producer_builders.contains_key(producer)
    }

    /// Expand a selected Effect plan into `graph`. Disabled optional Effects
    /// create External default resources for their declared output ports.
    pub fn expand(
        &self,
        graph: &mut RenderGraph,
        selection: &EffectSelectionPlan,
        device: &DeviceCapabilities,
    ) -> Result<EffectExpansionResult, EffectExpansionError> {
        self.expand_internal(
            graph,
            selection,
            device,
            None,
            ProducerSelectionOptions::default(),
        )
    }

    /// Expand a selection while resolving declared variant input ports through
    /// `producers` and materializing missing producers with registered
    /// producer builders.
    pub fn expand_with_producers(
        &self,
        graph: &mut RenderGraph,
        selection: &EffectSelectionPlan,
        device: &DeviceCapabilities,
        producers: &ProducerRegistry,
    ) -> Result<EffectExpansionResult, EffectExpansionError> {
        self.expand_internal(
            graph,
            selection,
            device,
            Some(producers),
            ProducerSelectionOptions::default(),
        )
    }

    /// Expand with an explicit Producer Registry selection policy.
    pub fn expand_with_producers_and_options(
        &self,
        graph: &mut RenderGraph,
        selection: &EffectSelectionPlan,
        device: &DeviceCapabilities,
        producers: &ProducerRegistry,
        producer_options: ProducerSelectionOptions,
    ) -> Result<EffectExpansionResult, EffectExpansionError> {
        self.expand_internal(graph, selection, device, Some(producers), producer_options)
    }

    fn expand_internal(
        &self,
        graph: &mut RenderGraph,
        selection: &EffectSelectionPlan,
        device: &DeviceCapabilities,
        producers: Option<&ProducerRegistry>,
        producer_options: ProducerSelectionOptions,
    ) -> Result<EffectExpansionResult, EffectExpansionError> {
        // Work on a clone so a builder failure cannot leave partially added
        // resources or passes in the caller's graph.
        let mut working = graph.clone();
        let result =
            self.expand_into(&mut working, selection, device, producers, producer_options)?;
        *graph = working;
        Ok(result)
    }

    fn expand_into(
        &self,
        graph: &mut RenderGraph,
        selection: &EffectSelectionPlan,
        device: &DeviceCapabilities,
        producers: Option<&ProducerRegistry>,
        producer_options: ProducerSelectionOptions,
    ) -> Result<EffectExpansionResult, EffectExpansionError> {
        let mut ports: BTreeMap<String, BoundPort> = BTreeMap::new();
        let mut seen_effects = BTreeSet::new();
        for selected in &selection.selected {
            if !seen_effects.insert(selected.effect.clone()) {
                return Err(EffectExpansionError::DuplicateSelectedEffect {
                    effect: selected.effect.clone(),
                });
            }
            if selected.disabled || selected.variant.is_none() {
                expand_disabled_effect(graph, selected, &mut ports)?;
                continue;
            }
            let variant_name = selected.variant.as_deref().unwrap_or_default();
            self.expand_enabled_variant(
                graph,
                selected,
                variant_name,
                &mut ports,
                device,
                ProducerSelection {
                    registry: producers,
                    options: producer_options,
                },
            )?;
        }
        Ok(EffectExpansionResult { ports })
    }

    fn expand_enabled_variant(
        &self,
        graph: &mut RenderGraph,
        selected: &SelectedEffect,
        variant_name: &str,
        ports: &mut BTreeMap<String, BoundPort>,
        device: &DeviceCapabilities,
        producer_selection: ProducerSelection<'_>,
    ) -> Result<(), EffectExpansionError> {
        self.expand_declared_inputs(
            graph,
            selected,
            variant_name,
            ports,
            device,
            producer_selection,
        )?;
        let builder = self
            .builders
            .get(&(selected.effect.clone(), variant_name.to_string()))
            .ok_or_else(|| EffectExpansionError::MissingVariantBuilder {
                effect: selected.effect.clone(),
                variant: variant_name.to_string(),
            })?;
        let expected_ports: BTreeSet<&str> = selected
            .outputs
            .iter()
            .map(|output| output.port.as_str())
            .collect();
        let context = EffectBuildContext {
            effect: &selected.effect,
            variant: variant_name,
            outputs: &selected.outputs,
            ports,
            device,
        };
        let built =
            builder
                .build(graph, &context)
                .map_err(|source| EffectExpansionError::GraphBuild {
                    effect: selected.effect.clone(),
                    variant: variant_name.to_string(),
                    source,
                })?;
        let returned_ports: BTreeSet<&str> = built.outputs.keys().map(String::as_str).collect();
        if let Some(undeclared) = returned_ports.difference(&expected_ports).next() {
            return Err(EffectExpansionError::UndeclaredOutputPort {
                effect: selected.effect.clone(),
                variant: variant_name.to_string(),
                port: (*undeclared).to_string(),
            });
        }
        for expected in &expected_ports {
            if !built.outputs.contains_key(*expected) {
                return Err(EffectExpansionError::MissingOutputPort {
                    effect: selected.effect.clone(),
                    variant: variant_name.to_string(),
                    port: (*expected).to_string(),
                });
            }
        }
        for output in &selected.outputs {
            let resource = built.outputs[&output.port];
            let desc = graph.resource(resource).ok_or_else(|| {
                EffectExpansionError::UnknownOutputResource {
                    effect: selected.effect.clone(),
                    variant: variant_name.to_string(),
                    port: output.port.clone(),
                    resource,
                }
            })?;
            if !resource_satisfies_contract(desc, &output.contract) {
                return Err(EffectExpansionError::OutputContractMismatch {
                    effect: selected.effect.clone(),
                    variant: variant_name.to_string(),
                    port: output.port.clone(),
                    resource,
                });
            }
            bind_port(
                ports,
                &selected.effect,
                Some(format!("{}:{variant_name}", selected.effect)),
                &output.port,
                &output.contract,
                resource,
            )?;
        }
        Ok(())
    }

    fn expand_declared_inputs(
        &self,
        graph: &mut RenderGraph,
        selected: &SelectedEffect,
        variant_name: &str,
        ports: &mut BTreeMap<String, BoundPort>,
        device: &DeviceCapabilities,
        producer_selection: ProducerSelection<'_>,
    ) -> Result<(), EffectExpansionError> {
        if selected.inputs.is_empty() {
            return Ok(());
        }
        let Some(registry) = producer_selection.registry else {
            let port = selected
                .inputs
                .first()
                .map(|input| input.port.clone())
                .unwrap_or_default();
            return Err(EffectExpansionError::ProducerRegistryRequired {
                effect: selected.effect.clone(),
                variant: variant_name.to_string(),
                port,
            });
        };
        let bound: BTreeMap<String, PortContract> = ports
            .iter()
            .map(|(port, bound)| (port.clone(), bound.contract.clone()))
            .collect();
        let plan = registry
            .resolve_with_bound_and_options(
                &selected.inputs,
                &bound,
                device,
                producer_selection.options,
            )
            .map_err(|source| EffectExpansionError::ProducerResolution {
                effect: selected.effect.clone(),
                variant: variant_name.to_string(),
                source,
            })?;
        for producer in plan.producers() {
            if let Some(existing) = ports.get(&producer.port) {
                if existing.contract.compatible_with(&producer.contract) {
                    continue;
                }
                return Err(EffectExpansionError::PortContractConflict {
                    effect: selected.effect.clone(),
                    port: producer.port.clone(),
                });
            }
            let builder = self.producer_builders.get(&producer.id).ok_or_else(|| {
                EffectExpansionError::MissingProducerBuilder {
                    effect: selected.effect.clone(),
                    variant: variant_name.to_string(),
                    producer: producer.id.clone(),
                    port: producer.port.clone(),
                }
            })?;
            let context = ProducerBuildContext {
                producer,
                ports,
                device,
            };
            let resource = builder.build(graph, &context).map_err(|source| {
                EffectExpansionError::ProducerGraphBuild {
                    effect: selected.effect.clone(),
                    variant: variant_name.to_string(),
                    producer: producer.id.clone(),
                    source,
                }
            })?;
            let desc = graph.resource(resource).ok_or_else(|| {
                EffectExpansionError::UnknownProducerResource {
                    effect: selected.effect.clone(),
                    variant: variant_name.to_string(),
                    producer: producer.id.clone(),
                    resource,
                }
            })?;
            if !resource_satisfies_contract(desc, &producer.contract) {
                return Err(EffectExpansionError::ProducerOutputContractMismatch {
                    effect: selected.effect.clone(),
                    variant: variant_name.to_string(),
                    producer: producer.id.clone(),
                    port: producer.port.clone(),
                    resource,
                });
            }
            bind_port(
                ports,
                &selected.effect,
                Some(producer.id.clone()),
                &producer.port,
                &producer.contract,
                resource,
            )?;
        }
        Ok(())
    }

    /// Expand a selection plan while falling back to later eligible Variants
    /// (or the optional disabled path) when a Variant builder is missing or
    /// fails. Returns the revised selection plan alongside bound ports.
    pub fn expand_with_fallback(
        &self,
        graph: &mut RenderGraph,
        effects: &EffectRegistry,
        selection: &EffectSelectionPlan,
        device: &DeviceCapabilities,
        options: EffectSelectionOptions,
    ) -> Result<EffectFallbackExpansion, EffectExpansionError> {
        self.expand_with_fallback_internal(graph, effects, selection, device, options, None)
    }

    /// Fallback-aware expansion that also resolves variant declarations through
    /// a [`ProducerRegistry`] and registered producer builders.
    pub fn expand_with_fallback_and_producers(
        &self,
        graph: &mut RenderGraph,
        effects: &EffectRegistry,
        selection: &EffectSelectionPlan,
        device: &DeviceCapabilities,
        options: EffectSelectionOptions,
        producers: &ProducerRegistry,
    ) -> Result<EffectFallbackExpansion, EffectExpansionError> {
        self.expand_with_fallback_internal(
            graph,
            effects,
            selection,
            device,
            options,
            Some(producers),
        )
    }

    fn expand_with_fallback_internal(
        &self,
        graph: &mut RenderGraph,
        effects: &EffectRegistry,
        selection: &EffectSelectionPlan,
        device: &DeviceCapabilities,
        options: EffectSelectionOptions,
        producers: Option<&ProducerRegistry>,
    ) -> Result<EffectFallbackExpansion, EffectExpansionError> {
        let mut working = graph.clone();
        let mut ports: BTreeMap<String, BoundPort> = BTreeMap::new();
        let mut seen_effects = BTreeSet::new();
        let mut remaining_budget = options.cost_budget;
        let mut selected_plan = EffectSelectionPlan {
            selected: Vec::new(),
            remaining_budget,
        };
        for selected in &selection.selected {
            if !seen_effects.insert(selected.effect.clone()) {
                return Err(EffectExpansionError::DuplicateSelectedEffect {
                    effect: selected.effect.clone(),
                });
            }
            let effect = effects.effect(&selected.effect).ok_or_else(|| {
                EffectExpansionError::UnknownEffect {
                    effect: selected.effect.clone(),
                }
            })?;
            if selected.disabled || selected.variant.is_none() {
                let mut trial_graph = working.clone();
                let mut trial_ports = ports.clone();
                expand_disabled_effect(&mut trial_graph, selected, &mut trial_ports)?;
                working = trial_graph;
                ports = trial_ports;
                selected_plan.selected.push(selected.clone());
                continue;
            }
            let start_variant = selected.variant.as_deref().unwrap_or_default();
            if !effect
                .variants
                .iter()
                .any(|variant| variant.name == start_variant)
            {
                return Err(EffectExpansionError::MissingVariantBuilder {
                    effect: selected.effect.clone(),
                    variant: start_variant.to_string(),
                });
            }
            let mut reasons = Vec::new();
            let mut chosen = None;
            for variant in &effect.variants {
                if let Some(reason) =
                    variant_rejection_reason(variant, device, options, remaining_budget)
                {
                    reasons.push(format!("{}: {reason}", variant.name));
                    continue;
                }
                let candidate = SelectedEffect {
                    effect: effect.id.clone(),
                    version: effect.version,
                    variant: Some(variant.name.clone()),
                    disabled: false,
                    cost: variant.cost,
                    inputs: variant.inputs.clone(),
                    outputs: variant.outputs.clone(),
                };
                let mut trial_graph = working.clone();
                let mut trial_ports = ports.clone();
                match self.expand_enabled_variant(
                    &mut trial_graph,
                    &candidate,
                    &variant.name,
                    &mut trial_ports,
                    device,
                    ProducerSelection {
                        registry: producers,
                        options: ProducerSelectionOptions {
                            quality: options.quality,
                            cost_budget: None,
                        },
                    },
                ) {
                    Ok(()) => {
                        chosen = Some((candidate, variant.clone(), trial_graph, trial_ports));
                        break;
                    }
                    Err(EffectExpansionError::PortContractConflict { effect, port }) => {
                        return Err(EffectExpansionError::PortContractConflict { effect, port });
                    }
                    Err(error) => reasons.push(format!("{}: {error}", variant.name)),
                }
            }
            if let Some((candidate, variant, trial_graph, trial_ports)) = chosen {
                if let Some(budget) = remaining_budget.as_mut() {
                    *budget = budget.saturating_sub(variant.cost);
                }
                working = trial_graph;
                ports = trial_ports;
                selected_plan.selected.push(candidate);
            } else if effect.optional {
                let candidate = SelectedEffect {
                    effect: effect.id.clone(),
                    version: effect.version,
                    variant: None,
                    disabled: true,
                    cost: 0,
                    inputs: Vec::new(),
                    outputs: effect.variants[0].outputs.clone(),
                };
                let mut trial_graph = working.clone();
                let mut trial_ports = ports.clone();
                expand_disabled_effect(&mut trial_graph, &candidate, &mut trial_ports)?;
                working = trial_graph;
                ports = trial_ports;
                selected_plan.selected.push(candidate);
            } else {
                return Err(EffectExpansionError::NoFallbackVariant {
                    effect: effect.id.clone(),
                    reasons,
                });
            }
        }
        selected_plan.remaining_budget = remaining_budget;
        *graph = working;
        Ok(EffectFallbackExpansion {
            ports,
            selection: selected_plan,
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct ProducerSelection<'a> {
    registry: Option<&'a ProducerRegistry>,
    options: ProducerSelectionOptions,
}

/// Result of expansion with Variant fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectFallbackExpansion {
    pub ports: BTreeMap<String, BoundPort>,
    pub selection: EffectSelectionPlan,
}

impl EffectFallbackExpansion {
    pub fn port(&self, name: &str) -> Option<&BoundPort> {
        self.ports.get(name)
    }

    pub fn resource(&self, name: &str) -> Option<ResourceId> {
        self.ports.get(name).map(|bound| bound.resource)
    }
}

/// Semantic ports bound after expanding selected Effects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectExpansionResult {
    pub ports: BTreeMap<String, BoundPort>,
}

impl EffectExpansionResult {
    pub fn port(&self, name: &str) -> Option<&BoundPort> {
        self.ports.get(name)
    }

    pub fn resource(&self, name: &str) -> Option<ResourceId> {
        self.ports.get(name).map(|bound| bound.resource)
    }
}

/// Errors from expansion registration or graph construction.
#[derive(Debug, Error)]
pub enum EffectExpansionError {
    #[error("effect '{effect}' / variant '{variant}' builder key must not be empty")]
    InvalidBuilderKey { effect: String, variant: String },
    #[error("builder for effect '{effect}' variant '{variant}' is registered more than once")]
    DuplicateVariantBuilder { effect: String, variant: String },
    #[error("producer builder key must not be empty")]
    InvalidProducerBuilderKey { producer: String },
    #[error("producer builder for '{producer}' is registered more than once")]
    DuplicateProducerBuilder { producer: String },
    #[error(
        "effect '{effect}' variant '{variant}' declares input port '{port}' but no ProducerRegistry was supplied"
    )]
    ProducerRegistryRequired {
        effect: String,
        variant: String,
        port: String,
    },
    #[error("effect '{effect}' variant '{variant}' could not resolve producer inputs: {source}")]
    ProducerResolution {
        effect: String,
        variant: String,
        #[source]
        source: ProducerResolutionError,
    },
    #[error(
        "effect '{effect}' variant '{variant}' requires producer '{producer}' for port '{port}' but no builder is registered"
    )]
    MissingProducerBuilder {
        effect: String,
        variant: String,
        producer: String,
        port: String,
    },
    #[error(
        "producer '{producer}' failed while expanding effect '{effect}' variant '{variant}': {source}"
    )]
    ProducerGraphBuild {
        effect: String,
        variant: String,
        producer: String,
        #[source]
        source: GraphError,
    },
    #[error(
        "producer '{producer}' returned unknown resource {resource:?} while expanding effect '{effect}' variant '{variant}'"
    )]
    UnknownProducerResource {
        effect: String,
        variant: String,
        producer: String,
        resource: ResourceId,
    },
    #[error(
        "producer '{producer}' resource {resource:?} does not satisfy port '{port}' contract for effect '{effect}' variant '{variant}'"
    )]
    ProducerOutputContractMismatch {
        effect: String,
        variant: String,
        producer: String,
        port: String,
        resource: ResourceId,
    },
    #[error("effect '{effect}' appears more than once in the selection plan")]
    DuplicateSelectedEffect { effect: String },
    #[error("selected effect '{effect}' is not registered")]
    UnknownEffect { effect: String },
    #[error("missing builder for effect '{effect}' variant '{variant}'")]
    MissingVariantBuilder { effect: String, variant: String },
    #[error("required effect '{effect}' has no builder-compatible variant: {reasons:?}")]
    NoFallbackVariant {
        effect: String,
        reasons: Vec<String>,
    },
    #[error("effect '{effect}' variant '{variant}' did not return declared output port '{port}'")]
    MissingOutputPort {
        effect: String,
        variant: String,
        port: String,
    },
    #[error("effect '{effect}' variant '{variant}' returned undeclared output port '{port}'")]
    UndeclaredOutputPort {
        effect: String,
        variant: String,
        port: String,
    },
    #[error(
        "effect '{effect}' variant '{variant}' referenced unknown resource {resource:?} for port '{port}'"
    )]
    UnknownOutputResource {
        effect: String,
        variant: String,
        port: String,
        resource: ResourceId,
    },
    #[error(
        "effect '{effect}' variant '{variant}' port '{port}' resource {resource:?} has an incompatible contract"
    )]
    OutputContractMismatch {
        effect: String,
        variant: String,
        port: String,
        resource: ResourceId,
    },
    #[error("output port '{port}' from effect '{effect}' conflicts with existing contract")]
    PortContractConflict { effect: String, port: String },
    #[error("graph construction failed for effect '{effect}' variant '{variant}': {source}")]
    GraphBuild {
        effect: String,
        variant: String,
        #[source]
        source: GraphError,
    },
    #[error("graph construction failed while expanding disabled effect '{effect}': {source}")]
    DisabledGraphBuild {
        effect: String,
        #[source]
        source: GraphError,
    },
}

fn expand_disabled_effect(
    graph: &mut RenderGraph,
    selected: &SelectedEffect,
    ports: &mut BTreeMap<String, BoundPort>,
) -> Result<(), EffectExpansionError> {
    for output in &selected.outputs {
        let mut desc = ResourceDesc::new(
            format!("effect.{}.{}", selected.effect, output.port),
            output.contract.kind,
            ResourceLifetime::External,
        )
        .with_formats(output.contract.formats.iter().copied())
        .with_sample_counts(output.contract.sample_counts.iter().copied())
        .with_owner(selected.effect.clone());
        if let Some(size) = &output.contract.size {
            desc = desc.with_size(*size);
        }
        let resource = graph.create_resource(desc).map_err(|source| {
            EffectExpansionError::DisabledGraphBuild {
                effect: selected.effect.clone(),
                source,
            }
        })?;
        bind_port(
            ports,
            &selected.effect,
            None,
            &output.port,
            &output.contract,
            resource,
        )?;
    }
    Ok(())
}

fn bind_port(
    ports: &mut BTreeMap<String, BoundPort>,
    effect: &str,
    producer: Option<String>,
    port: &str,
    contract: &PortContract,
    resource: ResourceId,
) -> Result<(), EffectExpansionError> {
    if let Some(existing) = ports.get(port)
        && !existing.contract.compatible_with(contract)
    {
        return Err(EffectExpansionError::PortContractConflict {
            effect: effect.to_string(),
            port: port.to_string(),
        });
    }
    ports.insert(
        port.to_string(),
        BoundPort {
            resource,
            contract: contract.clone(),
            producer,
        },
    );
    Ok(())
}

fn resource_satisfies_contract(desc: &ResourceDesc, contract: &PortContract) -> bool {
    if desc.kind != contract.kind {
        return false;
    }
    if !contract.formats.is_empty()
        && (desc.formats.is_empty()
            || !desc
                .formats
                .iter()
                .any(|format| contract.formats.contains(format)))
    {
        return false;
    }
    if !contract.sample_counts.is_empty() {
        let samples: Vec<u8> = if desc.kind.is_texture() && desc.sample_counts.is_empty() {
            vec![1]
        } else {
            desc.sample_counts.clone()
        };
        if !samples
            .iter()
            .any(|sample| contract.sample_counts.contains(sample))
        {
            return false;
        }
    }
    if let Some(size) = contract.size
        && desc.size != size
    {
        return false;
    }
    true
}
