//! Extension point declarations and contribution registry

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

use thiserror::Error;

/// Whether an extension point accepts one contribution or many keyed contributions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionCardinality {
    Single,
    Multiple,
}

/// Scope in which an extension point or contribution is valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionLifecycle {
    Engine,
    World,
    Editor,
    Overlay,
}

/// Static declaration of an extension point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionPointSpec {
    pub id: String,
    pub interface_version: u32,
    pub cardinality: ExtensionCardinality,
    pub lifecycle: ExtensionLifecycle,
    /// Enables explicit replacement while retaining the latest provider source.
    pub allow_override: bool,
}

impl ExtensionPointSpec {
    /// Create a multiple-contribution, engine-scoped point with overrides disabled.
    pub fn new(id: impl Into<String>, interface_version: u32) -> Self {
        Self {
            id: id.into(),
            interface_version,
            cardinality: ExtensionCardinality::Multiple,
            lifecycle: ExtensionLifecycle::Engine,
            allow_override: false,
        }
    }

    pub fn with_cardinality(mut self, cardinality: ExtensionCardinality) -> Self {
        self.cardinality = cardinality;
        self
    }

    pub fn with_lifecycle(mut self, lifecycle: ExtensionLifecycle) -> Self {
        self.lifecycle = lifecycle;
        self
    }

    pub fn allowing_override(mut self) -> Self {
        self.allow_override = true;
        self
    }
}

/// Metadata for one registered extension contribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionContributionInfo {
    pub point_id: String,
    pub key: String,
    pub source: String,
    pub interface_version: u32,
}

/// Errors from extension point declaration, registration, or resolution.
#[derive(Debug, Error)]
pub enum ExtensionError {
    #[error("extension registry is frozen")]
    Frozen,
    #[error("invalid extension point: {0}")]
    InvalidPoint(String),
    #[error("extension point '{0}' is already defined")]
    DuplicatePoint(String),
    #[error("unknown extension point '{0}'")]
    UnknownPoint(String),
    #[error("extension point '{point}' has an invalid contribution key '{key}'")]
    InvalidKey { point: String, key: String },
    #[error("extension point '{point}' contribution '{key}' has an empty source")]
    InvalidSource { point: String, key: String },
    #[error(
        "extension point '{point}' conflicts with contribution '{existing_key}' from '{existing_source}'; requested key '{key}' from '{requested_source}'"
    )]
    Conflict {
        point: String,
        key: String,
        requested_source: String,
        existing_key: String,
        existing_source: String,
    },
    #[error("extension point '{point}' has no contribution for key '{key}'")]
    MissingContribution { point: String, key: String },
    #[error("single-valued extension point '{point}' has no contribution")]
    MissingSingleContribution { point: String },
    #[error("extension point '{point}' is not single-valued")]
    CardinalityMismatch { point: String },
    #[error("extension point '{point}' contribution '{key}' has a different concrete type")]
    TypeMismatch { point: String, key: String },
}

struct ExtensionContribution {
    value: Arc<dyn Any + Send + Sync>,
    source: String,
}

struct ExtensionPointEntry {
    spec: ExtensionPointSpec,
    contributions: BTreeMap<String, ExtensionContribution>,
}

/// Frozen-able registry of extension point declarations and contributions.
pub struct ExtensionRegistry {
    points: BTreeMap<String, ExtensionPointEntry>,
    frozen: bool,
}

impl Default for ExtensionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ExtensionRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let contributions: usize = self
            .points
            .values()
            .map(|entry| entry.contributions.len())
            .sum();
        f.debug_struct("ExtensionRegistry")
            .field("points", &self.points.len())
            .field("contributions", &contributions)
            .field("frozen", &self.frozen)
            .finish()
    }
}

impl Clone for ExtensionRegistry {
    fn clone(&self) -> Self {
        let points = self
            .points
            .iter()
            .map(|(id, entry)| {
                let contributions = entry
                    .contributions
                    .iter()
                    .map(|(key, contribution)| {
                        (
                            key.clone(),
                            ExtensionContribution {
                                value: contribution.value.clone(),
                                source: contribution.source.clone(),
                            },
                        )
                    })
                    .collect();
                (
                    id.clone(),
                    ExtensionPointEntry {
                        spec: entry.spec.clone(),
                        contributions,
                    },
                )
            })
            .collect();
        Self {
            points,
            frozen: self.frozen,
        }
    }
}

impl ExtensionRegistry {
    pub fn new() -> Self {
        Self {
            points: BTreeMap::new(),
            frozen: false,
        }
    }

    pub fn define_point(&mut self, spec: ExtensionPointSpec) -> Result<(), ExtensionError> {
        if self.frozen {
            return Err(ExtensionError::Frozen);
        }
        if spec.id.trim().is_empty() {
            return Err(ExtensionError::InvalidPoint(
                "extension point id must not be empty".into(),
            ));
        }
        if self.points.contains_key(&spec.id) {
            return Err(ExtensionError::DuplicatePoint(spec.id));
        }
        let id = spec.id.clone();
        self.points.insert(
            id,
            ExtensionPointEntry {
                spec,
                contributions: BTreeMap::new(),
            },
        );
        Ok(())
    }

    pub fn point(&self, id: &str) -> Option<&ExtensionPointSpec> {
        self.points.get(id).map(|entry| &entry.spec)
    }

    /// All extension point declarations ordered by point id.
    pub fn point_specs(&self) -> Vec<ExtensionPointSpec> {
        self.points
            .values()
            .map(|entry| entry.spec.clone())
            .collect()
    }

    /// Metadata for every contribution, ordered by extension point id then key.
    pub fn contribution_infos(&self) -> Vec<ExtensionContributionInfo> {
        let mut infos = Vec::new();
        for (point_id, point) in &self.points {
            for (key, contribution) in &point.contributions {
                infos.push(ExtensionContributionInfo {
                    point_id: point_id.clone(),
                    key: key.clone(),
                    source: contribution.source.clone(),
                    interface_version: point.spec.interface_version,
                });
            }
        }
        infos
    }

    /// Register a contribution for a declared extension point.
    pub fn register<T>(
        &mut self,
        point_id: &str,
        key: &str,
        source: impl Into<String>,
        value: T,
    ) -> Result<(), ExtensionError>
    where
        T: Any + Send + Sync,
    {
        if self.frozen {
            return Err(ExtensionError::Frozen);
        }
        let source = source.into();
        let point = self
            .points
            .get_mut(point_id)
            .ok_or_else(|| ExtensionError::UnknownPoint(point_id.to_string()))?;
        if key.trim().is_empty() {
            return Err(ExtensionError::InvalidKey {
                point: point_id.to_string(),
                key: key.to_string(),
            });
        }
        if source.trim().is_empty() {
            return Err(ExtensionError::InvalidSource {
                point: point_id.to_string(),
                key: key.to_string(),
            });
        }

        let existing = match point.spec.cardinality {
            ExtensionCardinality::Single => point
                .contributions
                .iter()
                .next()
                .map(|(existing_key, contribution)| (existing_key.as_str(), contribution)),
            ExtensionCardinality::Multiple => point
                .contributions
                .get(key)
                .map(|contribution| (key, contribution)),
        };
        if let Some((existing_key, existing)) = existing {
            if !point.spec.allow_override {
                return Err(ExtensionError::Conflict {
                    point: point_id.to_string(),
                    key: key.to_string(),
                    requested_source: source,
                    existing_key: existing_key.to_string(),
                    existing_source: existing.source.clone(),
                });
            }
            if matches!(point.spec.cardinality, ExtensionCardinality::Single) {
                point.contributions.clear();
            }
        }

        point.contributions.insert(
            key.to_string(),
            ExtensionContribution {
                value: Arc::new(value),
                source,
            },
        );
        Ok(())
    }

    pub fn resolve<T>(&self, point_id: &str, key: &str) -> Result<Arc<T>, ExtensionError>
    where
        T: Any + Send + Sync,
    {
        let point = self
            .points
            .get(point_id)
            .ok_or_else(|| ExtensionError::UnknownPoint(point_id.to_string()))?;
        let contribution =
            point
                .contributions
                .get(key)
                .ok_or_else(|| ExtensionError::MissingContribution {
                    point: point_id.to_string(),
                    key: key.to_string(),
                })?;
        contribution
            .value
            .clone()
            .downcast::<T>()
            .map_err(|_| ExtensionError::TypeMismatch {
                point: point_id.to_string(),
                key: key.to_string(),
            })
    }

    pub fn resolve_single<T>(&self, point_id: &str) -> Result<Arc<T>, ExtensionError>
    where
        T: Any + Send + Sync,
    {
        let point = self
            .points
            .get(point_id)
            .ok_or_else(|| ExtensionError::UnknownPoint(point_id.to_string()))?;
        if point.spec.cardinality != ExtensionCardinality::Single {
            return Err(ExtensionError::CardinalityMismatch {
                point: point_id.to_string(),
            });
        }
        let (key, contribution) = point.contributions.iter().next().ok_or_else(|| {
            ExtensionError::MissingSingleContribution {
                point: point_id.to_string(),
            }
        })?;
        contribution
            .value
            .clone()
            .downcast::<T>()
            .map_err(|_| ExtensionError::TypeMismatch {
                point: point_id.to_string(),
                key: key.clone(),
            })
    }

    /// Contribution metadata for one point, ordered by contribution key.
    pub fn contributions(
        &self,
        point_id: &str,
    ) -> Result<Vec<ExtensionContributionInfo>, ExtensionError> {
        let point = self
            .points
            .get(point_id)
            .ok_or_else(|| ExtensionError::UnknownPoint(point_id.to_string()))?;
        Ok(point
            .contributions
            .iter()
            .map(|(key, contribution)| ExtensionContributionInfo {
                point_id: point_id.to_string(),
                key: key.clone(),
                source: contribution.source.clone(),
                interface_version: point.spec.interface_version,
            })
            .collect())
    }

    pub fn point_count(&self) -> usize {
        self.points.len()
    }

    pub fn contribution_count(&self) -> usize {
        self.points
            .values()
            .map(|entry| entry.contributions.len())
            .sum()
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    pub fn freeze(&mut self) {
        self.frozen = true;
    }

    pub(crate) fn snapshot(&self) -> Self {
        self.clone()
    }

    pub(crate) fn restore(&mut self, snapshot: Self) {
        *self = snapshot;
    }
}
