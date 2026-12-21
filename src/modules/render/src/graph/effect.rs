//! Effect and Variant selection model for RenderGraph plan construction.
//!
//! Selection is deterministic: enabled effects follow the requested order and
//! each effect chooses the first variant in declaration order whose capability,
//! quality, and cost constraints are satisfied.

use std::collections::{BTreeMap, BTreeSet};

use resonate_rhi::TextureFormat;
use thiserror::Error;

use crate::graph::producer::ProducerRequest;
use crate::graph::{ResourceKind, SizeExpr};

/// Ordered quality tier used by variant quality constraints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QualityTier {
    Low,
    Medium,
    High,
    Ultra,
}

/// Semantic capability names and numeric limits exposed by a device plan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceCapabilities {
    capabilities: BTreeSet<String>,
    limits: BTreeMap<String, u32>,
}

impl DeviceCapabilities {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capability(mut self, capability: impl Into<String>) -> Self {
        self.capabilities.insert(capability.into());
        self
    }

    pub fn with_limit(mut self, limit: impl Into<String>, value: u32) -> Self {
        self.limits.insert(limit.into(), value);
        self
    }

    pub fn has_capability(&self, capability: &str) -> bool {
        self.capabilities.contains(capability)
    }

    pub fn limit(&self, limit: &str) -> Option<u32> {
        self.limits.get(limit).copied()
    }
}

/// Resource contract exposed by an Effect output port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortContract {
    pub kind: ResourceKind,
    pub formats: Vec<TextureFormat>,
    pub sample_counts: Vec<u8>,
    pub size: Option<SizeExpr>,
}

impl PortContract {
    pub fn texture(formats: impl IntoIterator<Item = TextureFormat>) -> Self {
        Self {
            kind: ResourceKind::Texture2D,
            formats: formats.into_iter().collect(),
            sample_counts: vec![1],
            size: None,
        }
    }

    pub fn with_sample_counts(mut self, sample_counts: impl IntoIterator<Item = u8>) -> Self {
        self.sample_counts = sample_counts.into_iter().collect();
        self
    }

    pub fn with_size(mut self, size: SizeExpr) -> Self {
        self.size = Some(size);
        self
    }

    pub fn buffer(kind: ResourceKind) -> Self {
        Self {
            kind,
            formats: Vec::new(),
            sample_counts: Vec::new(),
            size: None,
        }
    }

    /// Returns true when two contracts can be satisfied by one shared resource contract.
    pub fn compatible_with(&self, other: &Self) -> bool {
        if self.kind != other.kind {
            return false;
        }
        if !self.formats.is_empty()
            && !other.formats.is_empty()
            && !self
                .formats
                .iter()
                .any(|format| other.formats.contains(format))
        {
            return false;
        }
        if !self.sample_counts.is_empty()
            && !other.sample_counts.is_empty()
            && !self
                .sample_counts
                .iter()
                .any(|sample| other.sample_counts.contains(sample))
        {
            return false;
        }
        if let (Some(left), Some(right)) = (&self.size, &other.size)
            && left != right
        {
            return false;
        }
        true
    }
}

/// One named output port and its contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectOutput {
    pub port: String,
    pub contract: PortContract,
}

impl EffectOutput {
    pub fn new(port: impl Into<String>, contract: PortContract) -> Self {
        Self {
            port: port.into(),
            contract,
        }
    }
}

/// One selectable implementation of an Effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectVariant {
    pub name: String,
    pub required_capabilities: BTreeSet<String>,
    pub required_limits: BTreeMap<String, u32>,
    pub min_quality: Option<QualityTier>,
    pub max_quality: Option<QualityTier>,
    pub cost: u32,
    /// Semantic input resources that expansion must bind before invoking this
    /// variant's builder. Already-bound ports satisfy matching requests.
    pub inputs: Vec<ProducerRequest>,
    pub outputs: Vec<EffectOutput>,
}

impl EffectVariant {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            required_capabilities: BTreeSet::new(),
            required_limits: BTreeMap::new(),
            min_quality: None,
            max_quality: None,
            cost: 0,
            inputs: Vec::new(),
            outputs: Vec::new(),
        }
    }

    pub fn with_cost(mut self, cost: u32) -> Self {
        self.cost = cost;
        self
    }

    pub fn require_capability(mut self, capability: impl Into<String>) -> Self {
        self.required_capabilities.insert(capability.into());
        self
    }

    pub fn require_limit(mut self, limit: impl Into<String>, minimum: u32) -> Self {
        self.required_limits.insert(limit.into(), minimum);
        self
    }

    pub fn with_min_quality(mut self, quality: QualityTier) -> Self {
        self.min_quality = Some(quality);
        self
    }

    pub fn with_max_quality(mut self, quality: QualityTier) -> Self {
        self.max_quality = Some(quality);
        self
    }

    pub fn with_input(mut self, request: ProducerRequest) -> Self {
        self.inputs.push(request);
        self
    }

    pub fn require_input(mut self, port: impl Into<String>, contract: PortContract) -> Self {
        self.inputs
            .push(ProducerRequest::with_contract(port, contract));
        self
    }

    pub fn with_output(mut self, port: impl Into<String>, contract: PortContract) -> Self {
        self.outputs.push(EffectOutput::new(port, contract));
        self
    }
}

/// Logical rendering Effect with an ordered variant list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectDesc {
    pub id: String,
    pub version: u32,
    pub optional: bool,
    pub dependencies: Vec<String>,
    pub variants: Vec<EffectVariant>,
}

impl EffectDesc {
    pub fn new(id: impl Into<String>, version: u32) -> Self {
        Self {
            id: id.into(),
            version,
            optional: false,
            dependencies: Vec::new(),
            variants: Vec::new(),
        }
    }

    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    pub fn required(mut self) -> Self {
        self.optional = false;
        self
    }

    pub fn depends_on(mut self, effect: impl Into<String>) -> Self {
        self.dependencies.push(effect.into());
        self
    }

    pub fn with_variant(mut self, variant: EffectVariant) -> Self {
        self.variants.push(variant);
        self
    }
}

/// Options controlling deterministic variant selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectSelectionOptions {
    pub quality: QualityTier,
    pub cost_budget: Option<u32>,
}

impl Default for EffectSelectionOptions {
    fn default() -> Self {
        Self {
            quality: QualityTier::Medium,
            cost_budget: None,
        }
    }
}

/// Resolved selection for one requested Effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedEffect {
    pub effect: String,
    pub version: u32,
    pub variant: Option<String>,
    pub disabled: bool,
    pub cost: u32,
    pub inputs: Vec<ProducerRequest>,
    pub outputs: Vec<EffectOutput>,
}

/// Deterministic result of selecting requested Effects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectSelectionPlan {
    pub selected: Vec<SelectedEffect>,
    pub remaining_budget: Option<u32>,
}

impl EffectSelectionPlan {
    pub fn selected(&self) -> &[SelectedEffect] {
        &self.selected
    }

    pub fn selected_effect(&self, effect: &str) -> Option<&SelectedEffect> {
        self.selected.iter().find(|entry| entry.effect == effect)
    }
}

/// Errors produced while validating Effects or selecting variants.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum EffectSelectionError {
    #[error("effect id must not be empty")]
    EmptyEffectId,
    #[error("effect '{effect}' version must be at least 1")]
    ZeroVersion { effect: String },
    #[error("duplicate effect id '{effect}'")]
    DuplicateEffectId { effect: String },
    #[error("effect '{effect}' must declare at least one variant")]
    NoVariants { effect: String },
    #[error("effect '{effect}' variant name must not be empty")]
    EmptyVariantName { effect: String },
    #[error("effect '{effect}' declares duplicate variant '{variant}'")]
    DuplicateVariantName { effect: String, variant: String },
    #[error(
        "effect '{effect}' variant '{variant}' declares invalid or duplicate input port '{port}'"
    )]
    InvalidInputPort {
        effect: String,
        variant: String,
        port: String,
    },
    #[error("effect '{effect}' variant '{variant}' declares output port '{port}' more than once")]
    DuplicateOutputPort {
        effect: String,
        variant: String,
        port: String,
    },
    #[error(
        "effect '{effect}' variant '{variant}' output contract differs from variant '{baseline}' for port '{port}'"
    )]
    InconsistentVariantOutputs {
        effect: String,
        variant: String,
        baseline: String,
        port: String,
    },
    #[error("unknown requested effect '{effect}'")]
    UnknownEffect { effect: String },
    #[error("effect '{effect}' depends on unknown effect '{dependency}'")]
    UnknownDependency { effect: String, dependency: String },
    #[error("effect dependency cycle detected among {cycle:?}")]
    EffectDependencyCycle { cycle: Vec<String> },
    #[error("effect '{effect}' requested more than once")]
    DuplicateRequest { effect: String },
    #[error(
        "effect '{effect}' output port '{port}' is incompatible with output from effect '{existing_effect}'"
    )]
    IncompatibleOutputContract {
        effect: String,
        port: String,
        existing_effect: String,
    },
    #[error("required effect '{effect}' has no satisfying variant: {reasons:?}")]
    NoSatisfyingVariant {
        effect: String,
        reasons: Vec<String>,
    },
}

/// Ordered registry of Effects validated at registration time.
#[derive(Debug, Default, Clone)]
pub struct EffectRegistry {
    effects: Vec<EffectDesc>,
}

impl EffectRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, effect: EffectDesc) -> Result<(), EffectSelectionError> {
        if effect.id.trim().is_empty() {
            return Err(EffectSelectionError::EmptyEffectId);
        }
        if effect.version == 0 {
            return Err(EffectSelectionError::ZeroVersion {
                effect: effect.id.clone(),
            });
        }
        if self.effect(&effect.id).is_some() {
            return Err(EffectSelectionError::DuplicateEffectId {
                effect: effect.id.clone(),
            });
        }
        validate_effect(&effect)?;
        self.effects.push(effect);
        Ok(())
    }

    pub fn effects(&self) -> &[EffectDesc] {
        &self.effects
    }

    pub fn effect(&self, id: &str) -> Option<&EffectDesc> {
        self.effects.iter().find(|effect| effect.id == id)
    }

    /// Select variants for the requested Effect IDs in order.
    pub fn select<I, S>(
        &self,
        enabled: I,
        device: &DeviceCapabilities,
        options: EffectSelectionOptions,
    ) -> Result<EffectSelectionPlan, EffectSelectionError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut requested = Vec::new();
        let mut seen = BTreeSet::new();
        for id in enabled {
            let id = id.as_ref().to_string();
            if !seen.insert(id.clone()) {
                return Err(EffectSelectionError::DuplicateRequest { effect: id });
            }
            if self.effect(&id).is_none() {
                return Err(EffectSelectionError::UnknownEffect { effect: id });
            }
            requested.push(id);
        }

        let mut required = BTreeSet::new();
        let mut pending = requested.clone();
        while let Some(id) = pending.pop() {
            if !required.insert(id.clone()) {
                continue;
            }
            let effect = self
                .effect(&id)
                .expect("requested effect or dependency was validated against the registry");
            for dependency in &effect.dependencies {
                if self.effect(dependency).is_none() {
                    return Err(EffectSelectionError::UnknownDependency {
                        effect: effect.id.clone(),
                        dependency: dependency.clone(),
                    });
                }
                pending.push(dependency.clone());
            }
        }
        let mut ordered = Vec::with_capacity(required.len());
        let mut remaining = required;
        while !remaining.is_empty() {
            let chosen = self
                .effects
                .iter()
                .find(|effect| {
                    remaining.contains(&effect.id)
                        && effect
                            .dependencies
                            .iter()
                            .all(|dependency| !remaining.contains(dependency))
                })
                .map(|effect| effect.id.clone());
            let Some(id) = chosen else {
                let cycle = self
                    .effects
                    .iter()
                    .filter(|effect| remaining.contains(&effect.id))
                    .map(|effect| effect.id.clone())
                    .collect();
                return Err(EffectSelectionError::EffectDependencyCycle { cycle });
            };
            remaining.remove(&id);
            ordered.push(id);
        }

        let mut remaining_budget = options.cost_budget;
        let mut selected = Vec::with_capacity(ordered.len());
        let mut produced_outputs: BTreeMap<String, (String, PortContract)> = BTreeMap::new();

        for id in ordered {
            let effect = self
                .effect(&id)
                .expect("requested effect was validated against the registry");
            let baseline_outputs = effect.variants[0].outputs.clone();
            for output in &baseline_outputs {
                if let Some((existing_effect, existing_contract)) =
                    produced_outputs.get(&output.port)
                    && !existing_contract.compatible_with(&output.contract)
                {
                    return Err(EffectSelectionError::IncompatibleOutputContract {
                        effect: effect.id.clone(),
                        port: output.port.clone(),
                        existing_effect: existing_effect.clone(),
                    });
                }
            }

            let mut reasons = Vec::new();
            let mut chosen = None;
            for variant in &effect.variants {
                match variant_rejection_reason(variant, device, options, remaining_budget) {
                    None => {
                        chosen = Some(variant);
                        break;
                    }
                    Some(reason) => reasons.push(format!("{}: {reason}", variant.name)),
                }
            }

            if let Some(variant) = chosen {
                if let Some(budget) = remaining_budget.as_mut() {
                    *budget -= variant.cost;
                }
                for output in &variant.outputs {
                    produced_outputs
                        .entry(output.port.clone())
                        .or_insert_with(|| (effect.id.clone(), output.contract.clone()));
                }
                selected.push(SelectedEffect {
                    effect: effect.id.clone(),
                    version: effect.version,
                    variant: Some(variant.name.clone()),
                    disabled: false,
                    cost: variant.cost,
                    inputs: variant.inputs.clone(),
                    outputs: variant.outputs.clone(),
                });
            } else if effect.optional {
                for output in &baseline_outputs {
                    produced_outputs
                        .entry(output.port.clone())
                        .or_insert_with(|| (effect.id.clone(), output.contract.clone()));
                }
                selected.push(SelectedEffect {
                    effect: effect.id.clone(),
                    version: effect.version,
                    variant: None,
                    disabled: true,
                    cost: 0,
                    inputs: Vec::new(),
                    outputs: baseline_outputs,
                });
            } else {
                return Err(EffectSelectionError::NoSatisfyingVariant {
                    effect: effect.id.clone(),
                    reasons,
                });
            }
        }

        Ok(EffectSelectionPlan {
            selected,
            remaining_budget,
        })
    }
}

fn validate_effect(effect: &EffectDesc) -> Result<(), EffectSelectionError> {
    if effect.variants.is_empty() {
        return Err(EffectSelectionError::NoVariants {
            effect: effect.id.clone(),
        });
    }
    let mut variant_names = BTreeSet::new();
    let mut baseline_outputs: Option<BTreeMap<String, PortContract>> = None;
    let baseline_name = effect.variants[0].name.clone();
    for variant in &effect.variants {
        if variant.name.trim().is_empty() {
            return Err(EffectSelectionError::EmptyVariantName {
                effect: effect.id.clone(),
            });
        }
        if !variant_names.insert(variant.name.clone()) {
            return Err(EffectSelectionError::DuplicateVariantName {
                effect: effect.id.clone(),
                variant: variant.name.clone(),
            });
        }
        let mut input_ports = BTreeSet::new();
        for input in &variant.inputs {
            if input.port.trim().is_empty() || !input_ports.insert(input.port.clone()) {
                return Err(EffectSelectionError::InvalidInputPort {
                    effect: effect.id.clone(),
                    variant: variant.name.clone(),
                    port: input.port.clone(),
                });
            }
        }
        let mut outputs = BTreeMap::new();
        for output in &variant.outputs {
            if outputs
                .insert(output.port.clone(), output.contract.clone())
                .is_some()
            {
                return Err(EffectSelectionError::DuplicateOutputPort {
                    effect: effect.id.clone(),
                    variant: variant.name.clone(),
                    port: output.port.clone(),
                });
            }
        }
        if let Some(baseline) = &baseline_outputs {
            for (port, contract) in &outputs {
                if baseline.get(port) != Some(contract) {
                    return Err(EffectSelectionError::InconsistentVariantOutputs {
                        effect: effect.id.clone(),
                        variant: variant.name.clone(),
                        baseline: baseline_name.clone(),
                        port: port.clone(),
                    });
                }
            }
            for port in baseline.keys() {
                if !outputs.contains_key(port) {
                    return Err(EffectSelectionError::InconsistentVariantOutputs {
                        effect: effect.id.clone(),
                        variant: variant.name.clone(),
                        baseline: baseline_name.clone(),
                        port: port.clone(),
                    });
                }
            }
        } else {
            baseline_outputs = Some(outputs);
        }
    }
    Ok(())
}

pub(crate) fn variant_rejection_reason(
    variant: &EffectVariant,
    device: &DeviceCapabilities,
    options: EffectSelectionOptions,
    remaining_budget: Option<u32>,
) -> Option<String> {
    let mut problems = Vec::new();
    for capability in &variant.required_capabilities {
        if !device.has_capability(capability) {
            problems.push(format!("missing capability '{capability}'"));
        }
    }
    for (limit, required) in &variant.required_limits {
        match device.limit(limit) {
            None => problems.push(format!("missing limit '{limit}' >= {required}")),
            Some(value) if value < *required => {
                problems.push(format!("limit '{limit}' {value} < {required}"));
            }
            Some(_) => {}
        }
    }
    if let Some(min_quality) = variant.min_quality
        && options.quality < min_quality
    {
        problems.push(format!(
            "quality {:?} below minimum {:?}",
            options.quality, min_quality
        ));
    }
    if let Some(max_quality) = variant.max_quality
        && options.quality > max_quality
    {
        problems.push(format!(
            "quality {:?} above maximum {:?}",
            options.quality, max_quality
        ));
    }
    if let Some(budget) = remaining_budget
        && variant.cost > budget
    {
        problems.push(format!(
            "cost {} exceeds remaining budget {budget}",
            variant.cost
        ));
    }
    if problems.is_empty() {
        None
    } else {
        Some(problems.join("; "))
    }
}
