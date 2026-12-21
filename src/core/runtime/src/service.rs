//! Frozen service registry scoped to the runtime

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::RuntimeError;
use crate::capability::CapabilityRegistry;
use crate::console::ConsoleRegistry;
use crate::cvar::CvarRegistry;
use crate::extensions::ExtensionRegistry;
use crate::settings::SettingsRegistry;
use crate::uri::UriSchemeRegistry;

/// Versioned service key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ServiceKey {
    pub name: String,
    pub version: u32,
}

impl ServiceKey {
    pub fn new(name: impl Into<String>, version: u32) -> Self {
        Self {
            name: name.into(),
            version,
        }
    }
}

struct ServiceEntry {
    value: Arc<dyn Any + Send + Sync>,
    sequence: u64,
}

impl std::fmt::Debug for ServiceEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceEntry").finish_non_exhaustive()
    }
}

/// Typed service registry; registration is rejected after `freeze`.
#[derive(Debug, Default)]
pub struct Services {
    entries: BTreeMap<ServiceKey, ServiceEntry>,
    extensions: ExtensionRegistry,
    uri_schemes: UriSchemeRegistry,
    cvars: CvarRegistry,
    console: ConsoleRegistry,
    settings: SettingsRegistry,
    capabilities: CapabilityRegistry,
    next_sequence: u64,
    frozen: bool,
}

impl Services {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn provide<T>(
        &mut self,
        name: impl Into<String>,
        version: u32,
        service: T,
    ) -> Result<(), RuntimeError>
    where
        T: Any + Send + Sync,
    {
        let key = ServiceKey::new(name, version);
        if self.frozen {
            return Err(RuntimeError::ServicesFrozen {
                name: key.name,
                version: key.version,
            });
        }
        if self.entries.contains_key(&key) {
            return Err(RuntimeError::ServiceAlreadyRegistered {
                name: key.name,
                version: key.version,
            });
        }
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.entries.insert(
            key,
            ServiceEntry {
                value: Arc::new(service),
                sequence,
            },
        );
        Ok(())
    }

    pub fn resolve<T>(&self, name: &str, version: u32) -> Result<Arc<T>, RuntimeError>
    where
        T: Any + Send + Sync,
    {
        let key = ServiceKey::new(name, version);
        let entry = self
            .entries
            .get(&key)
            .ok_or_else(|| RuntimeError::ServiceMissing {
                name: key.name.clone(),
                version,
            })?;
        entry
            .value
            .clone()
            .downcast::<T>()
            .map_err(|_| RuntimeError::ServiceTypeMismatch {
                name: key.name,
                version,
            })
    }

    pub fn contains(&self, name: &str, version: u32) -> bool {
        self.entries.contains_key(&ServiceKey::new(name, version))
    }

    pub fn service_keys(&self) -> Vec<ServiceKey> {
        self.entries.keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    pub fn extensions(&self) -> &ExtensionRegistry {
        &self.extensions
    }

    pub fn extensions_mut(&mut self) -> &mut ExtensionRegistry {
        &mut self.extensions
    }

    pub fn uri_schemes(&self) -> &UriSchemeRegistry {
        &self.uri_schemes
    }

    pub fn uri_schemes_mut(&mut self) -> &mut UriSchemeRegistry {
        &mut self.uri_schemes
    }

    pub fn cvars(&self) -> &CvarRegistry {
        &self.cvars
    }

    pub fn cvars_mut(&mut self) -> &mut CvarRegistry {
        &mut self.cvars
    }

    pub fn console(&self) -> &ConsoleRegistry {
        &self.console
    }

    pub fn console_mut(&mut self) -> &mut ConsoleRegistry {
        &mut self.console
    }

    pub fn settings(&self) -> &SettingsRegistry {
        &self.settings
    }

    pub fn settings_mut(&mut self) -> &mut SettingsRegistry {
        &mut self.settings
    }

    pub fn capabilities(&self) -> &CapabilityRegistry {
        &self.capabilities
    }

    pub fn capabilities_mut(&mut self) -> &mut CapabilityRegistry {
        &mut self.capabilities
    }

    pub(crate) fn freeze(&mut self) {
        self.frozen = true;
        self.extensions.freeze();
        self.uri_schemes.freeze();
        self.cvars.freeze();
        self.console.freeze();
        self.settings.freeze();
        self.capabilities.freeze();
    }

    pub(crate) fn mark(&self) -> u64 {
        self.next_sequence
    }

    /// Remove services registered since `mark`; used to clean up optional module failures.
    pub(crate) fn rollback_to(&mut self, mark: u64) {
        if self.frozen {
            return;
        }
        self.entries.retain(|_, entry| entry.sequence < mark);
        self.next_sequence = mark;
    }
}
