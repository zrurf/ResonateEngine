//! Layered, typed settings with source tracing and deferred change journal

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cvar::is_qualified_name;
use crate::settings_migration::SettingsDocument;

/// Persistence and ownership scope of a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingScope {
    Engine,
    Project,
    User,
}

/// Override layers in precedence order; later variants override earlier ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SettingLayer {
    ModuleDefaults,
    Project,
    PlatformProfile,
    User,
    TemporaryOverride,
}

/// Storage type of a setting value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingType {
    Bool,
    Int,
    Float,
    String,
}

impl SettingType {
    pub fn parse(self, text: &str) -> Result<SettingValue, String> {
        match self {
            Self::Bool => match text.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => Ok(SettingValue::Bool(true)),
                "false" | "0" | "no" | "off" => Ok(SettingValue::Bool(false)),
                _ => Err(format!("expected bool, got '{text}'")),
            },
            Self::Int => text
                .trim()
                .parse::<i64>()
                .map(SettingValue::Int)
                .map_err(|error| format!("expected int: {error}")),
            Self::Float => {
                let value = text
                    .trim()
                    .parse::<f64>()
                    .map_err(|error| format!("expected float: {error}"))?;
                if !value.is_finite() {
                    return Err("float must be finite".into());
                }
                Ok(SettingValue::Float(value))
            }
            Self::String => Ok(SettingValue::String(text.to_string())),
        }
    }
}

impl fmt::Display for SettingType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float => "float",
            Self::String => "string",
        })
    }
}

/// Typed setting value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum SettingValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

impl SettingValue {
    pub fn kind(&self) -> SettingType {
        match self {
            Self::Bool(_) => SettingType::Bool,
            Self::Int(_) => SettingType::Int,
            Self::Float(_) => SettingType::Float,
            Self::String(_) => SettingType::String,
        }
    }

    fn is_valid(&self) -> bool {
        !matches!(self, Self::Float(value) if !value.is_finite())
    }
}

impl fmt::Display for SettingValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(value) => write!(f, "{value}"),
            Self::Int(value) => write!(f, "{value}"),
            Self::Float(value) => write!(f, "{value}"),
            Self::String(value) => f.write_str(value),
        }
    }
}

/// Source of the effective value of a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingValueSource {
    Default,
    Layer(SettingLayer),
}

/// Static declaration of a setting.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingDescriptor {
    pub name: String,
    pub description: String,
    pub default: SettingValue,
    pub scope: SettingScope,
}

impl SettingDescriptor {
    pub fn new(name: impl Into<String>, default: SettingValue) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            default,
            scope: SettingScope::User,
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    pub fn with_scope(mut self, scope: SettingScope) -> Self {
        self.scope = scope;
        self
    }
}

/// One effective setting transition queued for dispatch at a safe boundary.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingChange {
    pub name: String,
    pub old: SettingValue,
    pub new: SettingValue,
    pub source: SettingValueSource,
}

/// Result of applying a persisted settings document to one layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsApplyReport {
    pub applied: usize,
    pub changed: usize,
}

/// Errors from setting registration or layer updates.
#[derive(Debug, Error)]
pub enum SettingError {
    #[error("settings registry is frozen")]
    Frozen,
    #[error("invalid setting name '{0}': expected '<namespace>.<name>'")]
    InvalidName(String),
    #[error("setting '{0}' is already registered")]
    DuplicateName(String),
    #[error("setting '{name}' default has invalid value: {message}")]
    InvalidDefault { name: String, message: String },
    #[error("unknown setting '{0}'")]
    UnknownSetting(String),
    #[error("setting '{name}' expects {expected}, got {actual}")]
    TypeMismatch {
        name: String,
        expected: SettingType,
        actual: SettingType,
    },
    #[error("invalid value for setting '{name}' ({kind}): {message}")]
    InvalidValue {
        name: String,
        kind: SettingType,
        message: String,
    },
}

struct SettingEntry {
    descriptor: SettingDescriptor,
    layers: BTreeMap<SettingLayer, SettingValue>,
}

impl SettingEntry {
    fn effective(&self) -> (&SettingValue, SettingValueSource) {
        match self.layers.iter().next_back() {
            Some((layer, value)) => (value, SettingValueSource::Layer(*layer)),
            None => (&self.descriptor.default, SettingValueSource::Default),
        }
    }
}

/// Handle returned when subscribing to setting changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SettingSubscriptionId(u64);

type SettingListener = Arc<dyn Fn(&SettingChange) + Send + Sync>;

#[derive(Clone)]
struct SettingSubscription {
    name: Option<String>,
    listener: SettingListener,
}

struct SettingsState {
    entries: BTreeMap<String, SettingEntry>,
    pending_changes: Vec<SettingChange>,
    subscriptions: BTreeMap<u64, SettingSubscription>,
    next_subscription_id: u64,
    frozen: bool,
}

/// Registry of typed settings with layered overrides and deferred change journal.
pub struct SettingsRegistry {
    state: RwLock<SettingsState>,
}

impl Default for SettingsRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for SettingsRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.read();
        f.debug_struct("SettingsRegistry")
            .field("entries", &state.entries.len())
            .field("pending_changes", &state.pending_changes.len())
            .field("subscriptions", &state.subscriptions.len())
            .field("frozen", &state.frozen)
            .finish()
    }
}

impl SettingsRegistry {
    pub fn new() -> Self {
        Self {
            state: RwLock::new(SettingsState {
                entries: BTreeMap::new(),
                pending_changes: Vec::new(),
                subscriptions: BTreeMap::new(),
                next_subscription_id: 1,
                frozen: false,
            }),
        }
    }

    pub fn register(&mut self, descriptor: SettingDescriptor) -> Result<(), SettingError> {
        if !is_qualified_name(&descriptor.name) {
            return Err(SettingError::InvalidName(descriptor.name));
        }
        if !descriptor.default.is_valid() {
            return Err(SettingError::InvalidDefault {
                name: descriptor.name,
                message: "float must be finite".into(),
            });
        }
        let mut state = self.state.write();
        if state.frozen {
            return Err(SettingError::Frozen);
        }
        if state.entries.contains_key(&descriptor.name) {
            return Err(SettingError::DuplicateName(descriptor.name));
        }
        let name = descriptor.name.clone();
        state.entries.insert(
            name,
            SettingEntry {
                descriptor,
                layers: BTreeMap::new(),
            },
        );
        Ok(())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.state.read().entries.contains_key(name)
    }

    pub fn len(&self) -> usize {
        self.state.read().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.state.read().entries.is_empty()
    }

    pub fn is_frozen(&self) -> bool {
        self.state.read().frozen
    }

    pub fn freeze(&mut self) {
        self.state.write().frozen = true;
    }

    pub fn descriptor(&self, name: &str) -> Result<SettingDescriptor, SettingError> {
        let state = self.state.read();
        let entry = state
            .entries
            .get(name)
            .ok_or_else(|| SettingError::UnknownSetting(name.to_string()))?;
        Ok(entry.descriptor.clone())
    }

    pub fn names(&self) -> Vec<String> {
        self.state.read().entries.keys().cloned().collect()
    }

    pub fn descriptors(&self) -> Vec<SettingDescriptor> {
        self.state
            .read()
            .entries
            .values()
            .map(|entry| entry.descriptor.clone())
            .collect()
    }

    pub fn value(&self, name: &str) -> Result<SettingValue, SettingError> {
        let state = self.state.read();
        let entry = state
            .entries
            .get(name)
            .ok_or_else(|| SettingError::UnknownSetting(name.to_string()))?;
        Ok(entry.effective().0.clone())
    }

    pub fn source(&self, name: &str) -> Result<SettingValueSource, SettingError> {
        let state = self.state.read();
        let entry = state
            .entries
            .get(name)
            .ok_or_else(|| SettingError::UnknownSetting(name.to_string()))?;
        Ok(entry.effective().1)
    }

    /// Value declared by one specific layer, without resolving precedence.
    pub fn layer_value(
        &self,
        layer: SettingLayer,
        name: &str,
    ) -> Result<Option<SettingValue>, SettingError> {
        let state = self.state.read();
        let entry = state
            .entries
            .get(name)
            .ok_or_else(|| SettingError::UnknownSetting(name.to_string()))?;
        Ok(entry.layers.get(&layer).cloned())
    }

    pub fn get_bool(&self, name: &str) -> Result<bool, SettingError> {
        match self.value(name)? {
            SettingValue::Bool(value) => Ok(value),
            value => Err(SettingError::TypeMismatch {
                name: name.to_string(),
                expected: SettingType::Bool,
                actual: value.kind(),
            }),
        }
    }

    pub fn get_int(&self, name: &str) -> Result<i64, SettingError> {
        match self.value(name)? {
            SettingValue::Int(value) => Ok(value),
            value => Err(SettingError::TypeMismatch {
                name: name.to_string(),
                expected: SettingType::Int,
                actual: value.kind(),
            }),
        }
    }

    pub fn get_float(&self, name: &str) -> Result<f64, SettingError> {
        match self.value(name)? {
            SettingValue::Float(value) => Ok(value),
            value => Err(SettingError::TypeMismatch {
                name: name.to_string(),
                expected: SettingType::Float,
                actual: value.kind(),
            }),
        }
    }

    pub fn get_string(&self, name: &str) -> Result<String, SettingError> {
        match self.value(name)? {
            SettingValue::String(value) => Ok(value),
            value => Err(SettingError::TypeMismatch {
                name: name.to_string(),
                expected: SettingType::String,
                actual: value.kind(),
            }),
        }
    }

    /// Set an override in `layer`; returns true when the effective value changed.
    pub fn set(
        &self,
        layer: SettingLayer,
        name: &str,
        value: SettingValue,
    ) -> Result<bool, SettingError> {
        let mut state = self.state.write();
        let entry = state
            .entries
            .get_mut(name)
            .ok_or_else(|| SettingError::UnknownSetting(name.to_string()))?;
        let kind = entry.descriptor.default.kind();
        if value.kind() != kind {
            return Err(SettingError::TypeMismatch {
                name: name.to_string(),
                expected: kind,
                actual: value.kind(),
            });
        }
        if !value.is_valid() {
            return Err(SettingError::InvalidValue {
                name: name.to_string(),
                kind,
                message: "float must be finite".into(),
            });
        }
        let (old, _) = entry.effective();
        let old = old.clone();
        entry.layers.insert(layer, value);
        let (new, source) = entry.effective();
        let new = new.clone();
        if old == new {
            return Ok(false);
        }
        state.pending_changes.push(SettingChange {
            name: name.to_string(),
            old,
            new,
            source,
        });
        Ok(true)
    }

    /// Parse console/config text according to the setting's type and set it in `layer`.
    pub fn set_text(
        &self,
        layer: SettingLayer,
        name: &str,
        text: &str,
    ) -> Result<bool, SettingError> {
        let kind = self.descriptor(name)?.default.kind();
        let value = kind
            .parse(text)
            .map_err(|message| SettingError::InvalidValue {
                name: name.to_string(),
                kind,
                message,
            })?;
        self.set(layer, name, value)
    }

    /// Remove an override from `layer`; returns true when the effective value changed.
    pub fn clear(&self, layer: SettingLayer, name: &str) -> Result<bool, SettingError> {
        let mut state = self.state.write();
        let entry = state
            .entries
            .get_mut(name)
            .ok_or_else(|| SettingError::UnknownSetting(name.to_string()))?;
        let (old, _) = entry.effective();
        let old = old.clone();
        if entry.layers.remove(&layer).is_none() {
            return Ok(false);
        }
        let (new, source) = entry.effective();
        let new = new.clone();
        if old == new {
            return Ok(false);
        }
        state.pending_changes.push(SettingChange {
            name: name.to_string(),
            old,
            new,
            source,
        });
        Ok(true)
    }

    /// Values overridden in one specific layer, ordered by setting name.
    pub fn export_layer(&self, layer: SettingLayer) -> BTreeMap<String, SettingValue> {
        let state = self.state.read();
        state
            .entries
            .iter()
            .filter_map(|(name, entry)| {
                entry
                    .layers
                    .get(&layer)
                    .map(|value| (name.clone(), value.clone()))
            })
            .collect()
    }

    /// Export one layer as a versioned settings document for persistence.
    pub fn export_document(&self, version: u32, layer: SettingLayer) -> SettingsDocument {
        SettingsDocument {
            version,
            values: self.export_layer(layer),
        }
    }

    /// Export one layer restricted to settings owned by `scope`.
    pub fn export_document_for_scope(
        &self,
        version: u32,
        layer: SettingLayer,
        scope: SettingScope,
    ) -> SettingsDocument {
        let state = self.state.read();
        let values = state
            .entries
            .iter()
            .filter_map(|(name, entry)| {
                if entry.descriptor.scope != scope {
                    return None;
                }
                entry
                    .layers
                    .get(&layer)
                    .map(|value| (name.clone(), value.clone()))
            })
            .collect();
        SettingsDocument { version, values }
    }

    /// Validate and apply all values from a migrated settings document to `layer`.
    pub fn apply_document(
        &self,
        layer: SettingLayer,
        document: &SettingsDocument,
    ) -> Result<SettingsApplyReport, SettingError> {
        let mut state = self.state.write();
        for (name, value) in &document.values {
            let entry = state
                .entries
                .get(name)
                .ok_or_else(|| SettingError::UnknownSetting(name.clone()))?;
            let kind = entry.descriptor.default.kind();
            if value.kind() != kind {
                return Err(SettingError::TypeMismatch {
                    name: name.clone(),
                    expected: kind,
                    actual: value.kind(),
                });
            }
            if !value.is_valid() {
                return Err(SettingError::InvalidValue {
                    name: name.clone(),
                    kind,
                    message: "float must be finite".into(),
                });
            }
        }
        let mut changes = Vec::new();
        for (name, value) in &document.values {
            let entry = state
                .entries
                .get_mut(name)
                .expect("validated setting remains present");
            let (old, _) = entry.effective();
            let old = old.clone();
            entry.layers.insert(layer, value.clone());
            let (new, source) = entry.effective();
            let new = new.clone();
            if old != new {
                changes.push(SettingChange {
                    name: name.clone(),
                    old,
                    new,
                    source,
                });
            }
        }
        let changed = changes.len();
        state.pending_changes.extend(changes);
        Ok(SettingsApplyReport {
            applied: document.values.len(),
            changed,
        })
    }

    /// Drain queued effective-value changes for dispatch at a safe frame/phase boundary.
    pub fn take_changes(&self) -> Vec<SettingChange> {
        let mut state = self.state.write();
        std::mem::take(&mut state.pending_changes)
    }

    /// Subscribe to changes for one setting (`Some(name)`) or all settings (`None`).
    pub fn subscribe<F>(&self, name: Option<&str>, listener: F) -> SettingSubscriptionId
    where
        F: Fn(&SettingChange) + Send + Sync + 'static,
    {
        let mut state = self.state.write();
        let id = state.next_subscription_id;
        state.next_subscription_id = state.next_subscription_id.saturating_add(1);
        state.subscriptions.insert(
            id,
            SettingSubscription {
                name: name.map(str::to_string),
                listener: Arc::new(listener),
            },
        );
        SettingSubscriptionId(id)
    }

    pub fn unsubscribe(&self, id: SettingSubscriptionId) -> bool {
        self.state.write().subscriptions.remove(&id.0).is_some()
    }

    pub fn subscription_count(&self) -> usize {
        self.state.read().subscriptions.len()
    }

    /// Dispatch queued changes to subscribers without holding the registry lock.
    ///
    /// Call this at a safe frame/phase boundary. Changes queued by a listener
    /// are left for the next dispatch call.
    pub fn dispatch_changes(&self) -> usize {
        let (changes, subscriptions) = {
            let mut state = self.state.write();
            if state.pending_changes.is_empty() {
                return 0;
            }
            (
                std::mem::take(&mut state.pending_changes),
                state.subscriptions.values().cloned().collect::<Vec<_>>(),
            )
        };
        let count = changes.len();
        for change in &changes {
            for subscription in &subscriptions {
                if subscription
                    .name
                    .as_deref()
                    .is_none_or(|name| name == change.name)
                {
                    (subscription.listener)(change);
                }
            }
        }
        count
    }

    pub(crate) fn snapshot(&self) -> Self {
        let state = self.state.read();
        let entries = state
            .entries
            .iter()
            .map(|(name, entry)| {
                (
                    name.clone(),
                    SettingEntry {
                        descriptor: entry.descriptor.clone(),
                        layers: entry.layers.clone(),
                    },
                )
            })
            .collect();
        Self {
            state: RwLock::new(SettingsState {
                entries,
                pending_changes: state.pending_changes.clone(),
                subscriptions: state.subscriptions.clone(),
                next_subscription_id: state.next_subscription_id,
                frozen: state.frozen,
            }),
        }
    }

    pub(crate) fn restore(&mut self, snapshot: Self) {
        *self = snapshot;
    }
}
