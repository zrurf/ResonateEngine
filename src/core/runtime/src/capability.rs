//! Typed capability definitions and immutable snapshots

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use parking_lot::RwLock;
use resonate_platform::HostInfo;
use thiserror::Error;

use crate::cvar::is_qualified_name;

/// Static declaration of a capability item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityDescriptor {
    pub id: String,
    pub description: String,
}

impl CapabilityDescriptor {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            description: String::new(),
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }
}

/// Errors from capability definition, publication, or typed queries.
#[derive(Debug, Error)]
pub enum CapabilityError {
    #[error("capability registry is frozen")]
    Frozen,
    #[error("invalid capability id '{0}': expected '<namespace>.<name>'")]
    InvalidName(String),
    #[error("capability '{0}' is already defined")]
    DuplicateName(String),
    #[error("unknown capability '{0}'")]
    UnknownCapability(String),
    #[error("capability '{id}' expects type '{expected}', requested '{actual}'")]
    TypeMismatch {
        id: String,
        expected: String,
        actual: String,
    },
}

struct CapabilityValueEntry {
    value: Arc<dyn Any + Send + Sync>,
    type_name: &'static str,
}

impl Clone for CapabilityValueEntry {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            type_name: self.type_name,
        }
    }
}

/// Immutable typed capability snapshot published as a complete value.
#[derive(Clone)]
pub struct CapabilitySnapshot {
    generation: u64,
    values: BTreeMap<String, CapabilityValueEntry>,
}

impl fmt::Debug for CapabilitySnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CapabilitySnapshot")
            .field("generation", &self.generation)
            .field("values", &self.values.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl CapabilitySnapshot {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn contains(&self, id: &str) -> bool {
        self.values.contains_key(id)
    }

    pub fn ids(&self) -> Vec<String> {
        self.values.keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Query a typed capability; missing capability returns `Ok(None)`.
    pub fn query<T>(&self, id: &str) -> Result<Option<Arc<T>>, CapabilityError>
    where
        T: Any + Send + Sync,
    {
        let Some(entry) = self.values.get(id) else {
            return Ok(None);
        };
        match entry.value.clone().downcast::<T>() {
            Ok(value) => Ok(Some(value)),
            Err(_) => Err(CapabilityError::TypeMismatch {
                id: id.to_string(),
                expected: entry.type_name.to_string(),
                actual: std::any::type_name::<T>().to_string(),
            }),
        }
    }

    /// Query a typed capability or return `default` when it is missing.
    pub fn query_or<T>(&self, id: &str, default: T) -> Result<T, CapabilityError>
    where
        T: Any + Send + Sync + Clone,
    {
        Ok(self
            .query::<T>(id)?
            .map(|value| (*value).clone())
            .unwrap_or(default))
    }
}

struct CapabilityState {
    definitions: BTreeMap<String, CapabilityDescriptor>,
    snapshot: Arc<CapabilitySnapshot>,
    missing_queries: Vec<String>,
    frozen: bool,
}

/// Registry of capability definitions and current immutable snapshot.
pub struct CapabilityRegistry {
    state: RwLock<CapabilityState>,
}

impl Default for CapabilityRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for CapabilityRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.read();
        f.debug_struct("CapabilityRegistry")
            .field("definitions", &state.definitions.len())
            .field("snapshot", &state.snapshot)
            .field("missing_queries", &state.missing_queries.len())
            .field("frozen", &state.frozen)
            .finish()
    }
}

impl CapabilityRegistry {
    pub fn new() -> Self {
        Self {
            state: RwLock::new(CapabilityState {
                definitions: BTreeMap::new(),
                snapshot: Arc::new(CapabilitySnapshot {
                    generation: 0,
                    values: BTreeMap::new(),
                }),
                missing_queries: Vec::new(),
                frozen: false,
            }),
        }
    }

    pub fn define(&mut self, descriptor: CapabilityDescriptor) -> Result<(), CapabilityError> {
        if !is_qualified_name(&descriptor.id) {
            return Err(CapabilityError::InvalidName(descriptor.id));
        }
        let mut state = self.state.write();
        if state.frozen {
            return Err(CapabilityError::Frozen);
        }
        if state.definitions.contains_key(&descriptor.id) {
            return Err(CapabilityError::DuplicateName(descriptor.id));
        }
        let id = descriptor.id.clone();
        state.definitions.insert(id, descriptor);
        Ok(())
    }

    pub fn contains_definition(&self, id: &str) -> bool {
        self.state.read().definitions.contains_key(id)
    }

    pub fn definition(&self, id: &str) -> Option<CapabilityDescriptor> {
        self.state.read().definitions.get(id).cloned()
    }

    pub fn definitions(&self) -> Vec<CapabilityDescriptor> {
        self.state.read().definitions.values().cloned().collect()
    }

    pub fn is_frozen(&self) -> bool {
        self.state.read().frozen
    }

    pub fn freeze(&mut self) {
        self.state.write().frozen = true;
    }

    pub fn snapshot(&self) -> Arc<CapabilitySnapshot> {
        self.state.read().snapshot.clone()
    }

    /// Publish a new capability value, producing a new snapshot generation.
    pub fn publish<T>(&self, id: &str, value: T) -> Result<Arc<CapabilitySnapshot>, CapabilityError>
    where
        T: Any + Send + Sync,
    {
        let mut state = self.state.write();
        if !state.definitions.contains_key(id) {
            return Err(CapabilityError::UnknownCapability(id.to_string()));
        }
        if let Some(existing) = state.snapshot.values.get(id)
            && !existing.value.is::<T>()
        {
            return Err(CapabilityError::TypeMismatch {
                id: id.to_string(),
                expected: existing.type_name.to_string(),
                actual: std::any::type_name::<T>().to_string(),
            });
        }
        let mut values = state.snapshot.values.clone();
        values.insert(
            id.to_string(),
            CapabilityValueEntry {
                value: Arc::new(value),
                type_name: std::any::type_name::<T>(),
            },
        );
        let next = Arc::new(CapabilitySnapshot {
            generation: state.snapshot.generation + 1,
            values,
        });
        state.snapshot = next.clone();
        Ok(next)
    }

    /// Define and publish the standard host facts as one new snapshot generation.
    ///
    /// Physical memory is defined but only published when the platform can
    /// report it. Existing definitions with the same IDs are rejected.
    pub fn install_host_info(
        &mut self,
        host: &HostInfo,
    ) -> Result<Arc<CapabilitySnapshot>, CapabilityError> {
        let mut state = self.state.write();
        if state.frozen {
            return Err(CapabilityError::Frozen);
        }
        let descriptors = host_capability_descriptors();
        for descriptor in &descriptors {
            if state.definitions.contains_key(&descriptor.id) {
                return Err(CapabilityError::DuplicateName(descriptor.id.clone()));
            }
        }
        for descriptor in descriptors {
            state.definitions.insert(descriptor.id.clone(), descriptor);
        }
        let mut values = state.snapshot.values.clone();
        insert_capability(&mut values, "platform.os", host.os_name().to_string());
        insert_capability(
            &mut values,
            "platform.architecture",
            host.architecture_name().to_string(),
        );
        insert_capability(
            &mut values,
            "platform.pointer_width",
            u32::from(host.pointer_width_bits),
        );
        insert_capability(
            &mut values,
            "platform.endianness",
            host.endianness_name().to_string(),
        );
        insert_capability(
            &mut values,
            "platform.logical_cpu_count",
            host.logical_cpu_count,
        );
        insert_capability(&mut values, "platform.page_size", host.page_size_bytes);
        if let Some(bytes) = host.physical_memory_bytes {
            insert_capability(&mut values, "platform.physical_memory", bytes);
        }
        let next = Arc::new(CapabilitySnapshot {
            generation: state.snapshot.generation + 1,
            values,
        });
        state.snapshot = next.clone();
        Ok(next)
    }

    /// Query the current snapshot and record missing lookups for diagnostics.
    pub fn query<T>(&self, id: &str) -> Result<Option<Arc<T>>, CapabilityError>
    where
        T: Any + Send + Sync,
    {
        let snapshot = self.snapshot();
        let result = snapshot.query::<T>(id)?;
        if result.is_none() {
            let mut state = self.state.write();
            if !state.missing_queries.iter().any(|missing| missing == id) {
                state.missing_queries.push(id.to_string());
            }
        }
        Ok(result)
    }

    pub fn query_or<T>(&self, id: &str, default: T) -> Result<T, CapabilityError>
    where
        T: Any + Send + Sync + Clone,
    {
        Ok(self
            .query::<T>(id)?
            .map(|value| (*value).clone())
            .unwrap_or(default))
    }

    /// Drain recorded missing capability queries for diagnostics.
    pub fn take_missing_queries(&self) -> Vec<String> {
        std::mem::take(&mut self.state.write().missing_queries)
    }

    pub(crate) fn snapshot_state(&self) -> Self {
        let state = self.state.read();
        Self {
            state: RwLock::new(CapabilityState {
                definitions: state.definitions.clone(),
                snapshot: state.snapshot.clone(),
                missing_queries: state.missing_queries.clone(),
                frozen: state.frozen,
            }),
        }
    }

    pub(crate) fn restore(&mut self, snapshot: Self) {
        *self = snapshot;
    }
}

/// Capability ids installed by [`CapabilityRegistry::install_host_info`].
pub const HOST_CAPABILITY_IDS: [&str; 7] = [
    "platform.os",
    "platform.architecture",
    "platform.pointer_width",
    "platform.endianness",
    "platform.logical_cpu_count",
    "platform.page_size",
    "platform.physical_memory",
];

fn host_capability_descriptors() -> Vec<CapabilityDescriptor> {
    [
        ("platform.os", "operating system family"),
        ("platform.architecture", "CPU architecture"),
        ("platform.pointer_width", "pointer width in bits"),
        ("platform.endianness", "byte endianness"),
        ("platform.logical_cpu_count", "logical CPU count"),
        ("platform.page_size", "memory page size in bytes"),
        ("platform.physical_memory", "physical memory in bytes"),
    ]
    .into_iter()
    .map(|(id, description)| CapabilityDescriptor::new(id).with_description(description))
    .collect()
}

fn insert_capability<T>(values: &mut BTreeMap<String, CapabilityValueEntry>, id: &str, value: T)
where
    T: Any + Send + Sync,
{
    values.insert(
        id.to_string(),
        CapabilityValueEntry {
            value: Arc::new(value),
            type_name: std::any::type_name::<T>(),
        },
    );
}
