//! Semantic resource producer registry with deterministic candidate selection
//! and recursive dependency resolution.

use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::graph::effect::{DeviceCapabilities, PortContract, QualityTier};

/// Request for a semantic resource port, optionally constraining its contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProducerRequest {
    pub port: String,
    pub contract: Option<PortContract>,
}

impl ProducerRequest {
    pub fn new(port: impl Into<String>) -> Self {
        Self {
            port: port.into(),
            contract: None,
        }
    }

    pub fn with_contract(port: impl Into<String>, contract: PortContract) -> Self {
        Self {
            port: port.into(),
            contract: Some(contract),
        }
    }
}

/// Declarative candidate producer for one semantic resource port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceProducer {
    pub id: String,
    pub port: String,
    pub contract: PortContract,
    pub dependencies: Vec<ProducerRequest>,
    pub required_capabilities: BTreeSet<String>,
    pub required_limits: BTreeMap<String, u32>,
    /// Relative cost used for deterministic candidate ranking and budgets.
    pub cost: u32,
    /// Inclusive minimum quality tier that may select this producer.
    pub min_quality: Option<QualityTier>,
    /// Inclusive maximum quality tier that may select this producer.
    pub max_quality: Option<QualityTier>,
}

impl ResourceProducer {
    pub fn new(id: impl Into<String>, port: impl Into<String>, contract: PortContract) -> Self {
        Self {
            id: id.into(),
            port: port.into(),
            contract,
            dependencies: Vec::new(),
            required_capabilities: BTreeSet::new(),
            required_limits: BTreeMap::new(),
            cost: 0,
            min_quality: None,
            max_quality: None,
        }
    }

    pub fn depends_on(mut self, request: ProducerRequest) -> Self {
        self.dependencies.push(request);
        self
    }

    pub fn depend_port(mut self, port: impl Into<String>) -> Self {
        self.dependencies.push(ProducerRequest::new(port));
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

    pub fn with_cost(mut self, cost: u32) -> Self {
        self.cost = cost;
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
}

/// Options controlling producer candidate filtering, ranking, and budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProducerSelectionOptions {
    pub quality: QualityTier,
    /// Optional total-cost budget across unique producers in the plan.
    pub cost_budget: Option<u32>,
}

impl Default for ProducerSelectionOptions {
    fn default() -> Self {
        Self {
            quality: QualityTier::Medium,
            cost_budget: None,
        }
    }
}

/// One producer selected into a resolution plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProducer {
    pub id: String,
    pub port: String,
    pub contract: PortContract,
    pub dependencies: Vec<String>,
    pub cost: u32,
}

/// Dependency-ordered producers satisfying a set of requests.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProducerResolutionPlan {
    producers: Vec<ResolvedProducer>,
    by_port: BTreeMap<String, usize>,
    total_cost: u32,
}

impl ProducerResolutionPlan {
    pub fn producers(&self) -> &[ResolvedProducer] {
        &self.producers
    }

    pub fn producer_for(&self, port: &str) -> Option<&ResolvedProducer> {
        self.by_port
            .get(port)
            .and_then(|index| self.producers.get(*index))
    }

    pub fn outputs(&self) -> BTreeMap<String, PortContract> {
        self.producers
            .iter()
            .map(|producer| (producer.port.clone(), producer.contract.clone()))
            .collect()
    }

    pub fn total_cost(&self) -> u32 {
        self.total_cost
    }
}

/// Errors from producer registration or resolution.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ProducerResolutionError {
    #[error("producer id must not be empty")]
    EmptyProducerId,
    #[error("producer id '{id}' is registered more than once")]
    DuplicateProducerId { id: String },
    #[error("producer '{id}' port must not be empty")]
    EmptyPort { id: String },
    #[error("producer '{id}' quality range is invalid: min {min:?} > max {max:?}")]
    InvalidQualityRange {
        id: String,
        min: QualityTier,
        max: QualityTier,
    },
    #[error("no satisfying producer for port '{port}': {reasons:?}")]
    NoProducer { port: String, reasons: Vec<String> },
}

#[derive(Debug, Default, Clone)]
struct ResolutionOutput {
    resolved: BTreeMap<String, ResolvedProducer>,
    order: Vec<String>,
}

/// Ordered registry of resource producers grouped by semantic port.
#[derive(Debug, Default, Clone)]
pub struct ProducerRegistry {
    producers: Vec<ResourceProducer>,
    by_port: BTreeMap<String, Vec<usize>>,
    ids: BTreeSet<String>,
}

impl ProducerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, producer: ResourceProducer) -> Result<(), ProducerResolutionError> {
        if producer.id.trim().is_empty() {
            return Err(ProducerResolutionError::EmptyProducerId);
        }
        if producer.port.trim().is_empty() {
            return Err(ProducerResolutionError::EmptyPort {
                id: producer.id.clone(),
            });
        }
        if let (Some(min), Some(max)) = (producer.min_quality, producer.max_quality)
            && min > max
        {
            return Err(ProducerResolutionError::InvalidQualityRange {
                id: producer.id.clone(),
                min,
                max,
            });
        }
        if !self.ids.insert(producer.id.clone()) {
            return Err(ProducerResolutionError::DuplicateProducerId {
                id: producer.id.clone(),
            });
        }
        let index = self.producers.len();
        self.by_port
            .entry(producer.port.clone())
            .or_default()
            .push(index);
        self.producers.push(producer);
        Ok(())
    }

    pub fn producers(&self) -> &[ResourceProducer] {
        &self.producers
    }

    /// Resolve requests recursively, ranking candidates by cost and
    /// registration order with default selection options.
    pub fn resolve(
        &self,
        requests: &[ProducerRequest],
        device: &DeviceCapabilities,
    ) -> Result<ProducerResolutionPlan, ProducerResolutionError> {
        self.resolve_with_bound_and_options(
            requests,
            &BTreeMap::new(),
            device,
            ProducerSelectionOptions::default(),
        )
    }

    /// Resolve requests while treating ports already bound by the caller as
    /// satisfied external outputs. Bound outputs are validated against each
    /// request contract and are not included in the returned plan.
    pub fn resolve_with_bound(
        &self,
        requests: &[ProducerRequest],
        bound: &BTreeMap<String, PortContract>,
        device: &DeviceCapabilities,
    ) -> Result<ProducerResolutionPlan, ProducerResolutionError> {
        self.resolve_with_bound_and_options(
            requests,
            bound,
            device,
            ProducerSelectionOptions::default(),
        )
    }

    /// Resolve requests with bound outputs plus quality and cost-budget
    /// filtering. Candidates are tried from lowest to highest cost; equal-cost
    /// candidates retain registration order.
    pub fn resolve_with_bound_and_options(
        &self,
        requests: &[ProducerRequest],
        bound: &BTreeMap<String, PortContract>,
        device: &DeviceCapabilities,
        options: ProducerSelectionOptions,
    ) -> Result<ProducerResolutionPlan, ProducerResolutionError> {
        let mut output = ResolutionOutput::default();
        let active = Vec::new();
        for request in requests {
            self.resolve_request(request, bound, device, options, &active, &mut output)?;
        }
        let mut producers = Vec::with_capacity(output.order.len());
        let mut by_port = BTreeMap::new();
        for port in output.order {
            if let Some(producer) = output.resolved.get(&port) {
                by_port.insert(port, producers.len());
                producers.push(producer.clone());
            }
        }
        let total_cost = producers
            .iter()
            .fold(0u32, |total, producer| total.saturating_add(producer.cost));
        Ok(ProducerResolutionPlan {
            producers,
            by_port,
            total_cost,
        })
    }

    fn resolve_request(
        &self,
        request: &ProducerRequest,
        bound: &BTreeMap<String, PortContract>,
        device: &DeviceCapabilities,
        options: ProducerSelectionOptions,
        active: &[String],
        output: &mut ResolutionOutput,
    ) -> Result<(), ProducerResolutionError> {
        if let Some(existing) = bound.get(&request.port) {
            if let Some(contract) = &request.contract
                && !existing.compatible_with(contract)
            {
                return Err(ProducerResolutionError::NoProducer {
                    port: request.port.clone(),
                    reasons: vec!["bound port contract is incompatible with request".to_string()],
                });
            }
            return Ok(());
        }
        if let Some(existing) = output.resolved.get(&request.port) {
            if let Some(contract) = &request.contract
                && !existing.contract.compatible_with(contract)
            {
                return Err(ProducerResolutionError::NoProducer {
                    port: request.port.clone(),
                    reasons: vec![format!(
                        "port is already produced by '{}' with an incompatible contract",
                        existing.id
                    )],
                });
            }
            return Ok(());
        }
        if active.iter().any(|port| port == &request.port) {
            let mut chain = active.to_vec();
            chain.push(request.port.clone());
            return Err(ProducerResolutionError::NoProducer {
                port: request.port.clone(),
                reasons: vec![format!("dependency cycle: {chain:?}")],
            });
        }
        let mut reasons = Vec::new();
        if let Some(indices) = self.by_port.get(&request.port) {
            let mut trial_active = active.to_vec();
            trial_active.push(request.port.clone());
            let mut candidates = indices.clone();
            candidates.sort_by_key(|&index| (self.producers[index].cost, index));
            for index in candidates {
                let candidate = &self.producers[index];
                let mut candidate_reasons = Vec::new();
                if let Some(contract) = &request.contract
                    && !candidate.contract.compatible_with(contract)
                {
                    candidate_reasons
                        .push("output contract is incompatible with request".to_string());
                }
                if let Some(min) = candidate.min_quality
                    && options.quality < min
                {
                    candidate_reasons.push(format!(
                        "quality {:?} below minimum {:?}",
                        options.quality, min
                    ));
                }
                if let Some(max) = candidate.max_quality
                    && options.quality > max
                {
                    candidate_reasons.push(format!(
                        "quality {:?} above maximum {:?}",
                        options.quality, max
                    ));
                }
                for capability in &candidate.required_capabilities {
                    if !device.has_capability(capability) {
                        candidate_reasons.push(format!("missing capability '{capability}'"));
                    }
                }
                for (limit, minimum) in &candidate.required_limits {
                    match device.limit(limit) {
                        None => {
                            candidate_reasons.push(format!("missing limit '{limit}' >= {minimum}"))
                        }
                        Some(value) if value < *minimum => {
                            candidate_reasons.push(format!("limit '{limit}' {value} < {minimum}"))
                        }
                        Some(_) => {}
                    }
                }
                if !candidate_reasons.is_empty() {
                    reasons.push(format!(
                        "{}: {}",
                        candidate.id,
                        candidate_reasons.join(", ")
                    ));
                    continue;
                }
                let mut trial_output = output.clone();
                let mut dependencies_ok = true;
                for dependency in &candidate.dependencies {
                    if let Err(error) = self.resolve_request(
                        dependency,
                        bound,
                        device,
                        options,
                        &trial_active,
                        &mut trial_output,
                    ) {
                        candidate_reasons.push(error.to_string());
                        dependencies_ok = false;
                        break;
                    }
                }
                if !dependencies_ok {
                    reasons.push(format!(
                        "{}: {}",
                        candidate.id,
                        candidate_reasons.join(", ")
                    ));
                    continue;
                }
                if let Some(existing) = trial_output.resolved.get(&candidate.port) {
                    if !existing.contract.compatible_with(&candidate.contract) {
                        reasons.push(format!(
                            "{}: port is already produced by '{}' with an incompatible contract",
                            candidate.id, existing.id
                        ));
                        continue;
                    }
                    *output = trial_output;
                    return Ok(());
                }
                trial_output.resolved.insert(
                    candidate.port.clone(),
                    ResolvedProducer {
                        id: candidate.id.clone(),
                        port: candidate.port.clone(),
                        contract: candidate.contract.clone(),
                        dependencies: candidate
                            .dependencies
                            .iter()
                            .map(|dependency| dependency.port.clone())
                            .collect(),
                        cost: candidate.cost,
                    },
                );
                if let Some(budget) = options.cost_budget {
                    let total_cost = trial_output
                        .resolved
                        .values()
                        .fold(0u32, |total, producer| total.saturating_add(producer.cost));
                    if total_cost > budget {
                        reasons.push(format!(
                            "{}: total cost {total_cost} exceeds budget {budget}",
                            candidate.id
                        ));
                        continue;
                    }
                }
                trial_output.order.push(candidate.port.clone());
                *output = trial_output;
                return Ok(());
            }
        }
        if reasons.is_empty() {
            reasons.push("no producer registered for port".to_string());
        }
        Err(ProducerResolutionError::NoProducer {
            port: request.port.clone(),
            reasons,
        })
    }
}
