//! Typed console variables with flags, deferred change journal, and freeze support

use std::collections::BTreeMap;
use std::fmt;
use std::ops::BitOr;
use std::sync::Arc;

use parking_lot::RwLock;
use thiserror::Error;

/// Minimal CVar flags for visibility, persistence, and reload behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CvarFlags(u8);

impl CvarFlags {
    pub const NONE: Self = Self(0);
    pub const READ_ONLY: Self = Self(1 << 0);
    pub const ARCHIVE: Self = Self(1 << 1);
    pub const DEVELOPMENT_ONLY: Self = Self(1 << 2);
    pub const CHEAT: Self = Self(1 << 3);
    pub const REQUIRES_RELOAD: Self = Self(1 << 4);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Development-only and cheat variables are stripped from release builds.
    pub const fn hidden_in_release(self) -> bool {
        self.contains(Self::DEVELOPMENT_ONLY) || self.contains(Self::CHEAT)
    }
}

impl BitOr for CvarFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

/// Storage type of a CVar value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CvarType {
    Bool,
    Int,
    Float,
    String,
}

impl CvarType {
    /// Parse textual console input according to this type.
    pub fn parse(self, text: &str) -> Result<CvarValue, String> {
        match self {
            Self::Bool => match text.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => Ok(CvarValue::Bool(true)),
                "false" | "0" | "no" | "off" => Ok(CvarValue::Bool(false)),
                _ => Err(format!("expected bool, got '{text}'")),
            },
            Self::Int => text
                .trim()
                .parse::<i64>()
                .map(CvarValue::Int)
                .map_err(|error| format!("expected int: {error}")),
            Self::Float => {
                let value = text
                    .trim()
                    .parse::<f64>()
                    .map_err(|error| format!("expected float: {error}"))?;
                if !value.is_finite() {
                    return Err("float must be finite".into());
                }
                Ok(CvarValue::Float(value))
            }
            Self::String => Ok(CvarValue::String(text.to_string())),
        }
    }
}

impl fmt::Display for CvarType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float => "float",
            Self::String => "string",
        })
    }
}

/// Typed CVar value.
#[derive(Debug, Clone, PartialEq)]
pub enum CvarValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

impl CvarValue {
    pub fn kind(&self) -> CvarType {
        match self {
            Self::Bool(_) => CvarType::Bool,
            Self::Int(_) => CvarType::Int,
            Self::Float(_) => CvarType::Float,
            Self::String(_) => CvarType::String,
        }
    }

    fn is_valid(&self) -> bool {
        !matches!(self, Self::Float(value) if !value.is_finite())
    }
}

impl fmt::Display for CvarValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(value) => write!(f, "{value}"),
            Self::Int(value) => write!(f, "{value}"),
            Self::Float(value) => write!(f, "{value}"),
            Self::String(value) => f.write_str(value),
        }
    }
}

/// Static declaration of a CVar.
#[derive(Debug, Clone, PartialEq)]
pub struct CvarDescriptor {
    pub name: String,
    pub description: String,
    pub default: CvarValue,
    pub flags: CvarFlags,
}

impl CvarDescriptor {
    pub fn new(name: impl Into<String>, default: CvarValue) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            default,
            flags: CvarFlags::NONE,
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    pub fn with_flags(mut self, flags: CvarFlags) -> Self {
        self.flags = flags;
        self
    }
}

/// One queued value transition for dispatch on the owning thread.
#[derive(Debug, Clone, PartialEq)]
pub struct CvarChange {
    pub name: String,
    pub old: CvarValue,
    pub new: CvarValue,
}

/// Errors from CVar registration or value updates.
#[derive(Debug, Error)]
pub enum CvarError {
    #[error("CVar registry is frozen")]
    Frozen,
    #[error("invalid CVar name '{0}': expected '<namespace>.<name>'")]
    InvalidName(String),
    #[error("CVar '{0}' is already registered")]
    DuplicateName(String),
    #[error("CVar '{name}' default has invalid value: {message}")]
    InvalidDefault { name: String, message: String },
    #[error("unknown CVar '{0}'")]
    UnknownCvar(String),
    #[error("CVar '{0}' is read-only")]
    ReadOnly(String),
    #[error("CVar '{name}' expects {expected}, got {actual}")]
    TypeMismatch {
        name: String,
        expected: CvarType,
        actual: CvarType,
    },
    #[error("invalid value for CVar '{name}' ({kind}): {message}")]
    InvalidValue {
        name: String,
        kind: CvarType,
        message: String,
    },
}

struct CvarEntry {
    descriptor: CvarDescriptor,
    value: CvarValue,
}

/// Handle returned when subscribing to CVar changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CvarSubscriptionId(u64);

type CvarListener = Arc<dyn Fn(&CvarChange) + Send + Sync>;

#[derive(Clone)]
struct CvarSubscription {
    name: Option<String>,
    listener: CvarListener,
}

struct CvarState {
    vars: BTreeMap<String, CvarEntry>,
    pending_changes: Vec<CvarChange>,
    subscriptions: BTreeMap<u64, CvarSubscription>,
    next_subscription_id: u64,
    frozen: bool,
}

/// Registry of typed CVars; registration freezes after initialization while values remain mutable.
pub struct CvarRegistry {
    state: RwLock<CvarState>,
}

impl Default for CvarRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for CvarRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state.read();
        f.debug_struct("CvarRegistry")
            .field("vars", &state.vars.len())
            .field("pending_changes", &state.pending_changes.len())
            .field("subscriptions", &state.subscriptions.len())
            .field("frozen", &state.frozen)
            .finish()
    }
}

impl CvarRegistry {
    pub fn new() -> Self {
        Self {
            state: RwLock::new(CvarState {
                vars: BTreeMap::new(),
                pending_changes: Vec::new(),
                subscriptions: BTreeMap::new(),
                next_subscription_id: 1,
                frozen: false,
            }),
        }
    }

    pub fn register(&mut self, descriptor: CvarDescriptor) -> Result<(), CvarError> {
        if !is_qualified_name(&descriptor.name) {
            return Err(CvarError::InvalidName(descriptor.name));
        }
        if !descriptor.default.is_valid() {
            return Err(CvarError::InvalidDefault {
                name: descriptor.name,
                message: "float must be finite".into(),
            });
        }
        let mut state = self.state.write();
        if state.frozen {
            return Err(CvarError::Frozen);
        }
        if state.vars.contains_key(&descriptor.name) {
            return Err(CvarError::DuplicateName(descriptor.name));
        }
        let value = descriptor.default.clone();
        let name = descriptor.name.clone();
        state.vars.insert(name, CvarEntry { descriptor, value });
        Ok(())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.state.read().vars.contains_key(name)
    }

    pub fn len(&self) -> usize {
        self.state.read().vars.len()
    }

    pub fn is_empty(&self) -> bool {
        self.state.read().vars.is_empty()
    }

    pub fn is_frozen(&self) -> bool {
        self.state.read().frozen
    }

    pub fn freeze(&mut self) {
        self.state.write().frozen = true;
    }

    pub fn descriptor(&self, name: &str) -> Result<CvarDescriptor, CvarError> {
        let state = self.state.read();
        let entry = state
            .vars
            .get(name)
            .ok_or_else(|| CvarError::UnknownCvar(name.to_string()))?;
        Ok(entry.descriptor.clone())
    }

    pub fn names(&self) -> Vec<String> {
        self.state.read().vars.keys().cloned().collect()
    }

    pub fn descriptors(&self) -> Vec<CvarDescriptor> {
        self.state
            .read()
            .vars
            .values()
            .map(|entry| entry.descriptor.clone())
            .collect()
    }

    pub fn value(&self, name: &str) -> Result<CvarValue, CvarError> {
        let state = self.state.read();
        let entry = state
            .vars
            .get(name)
            .ok_or_else(|| CvarError::UnknownCvar(name.to_string()))?;
        Ok(entry.value.clone())
    }

    pub fn get_bool(&self, name: &str) -> Result<bool, CvarError> {
        match self.value(name)? {
            CvarValue::Bool(value) => Ok(value),
            value => Err(CvarError::TypeMismatch {
                name: name.to_string(),
                expected: CvarType::Bool,
                actual: value.kind(),
            }),
        }
    }

    pub fn get_int(&self, name: &str) -> Result<i64, CvarError> {
        match self.value(name)? {
            CvarValue::Int(value) => Ok(value),
            value => Err(CvarError::TypeMismatch {
                name: name.to_string(),
                expected: CvarType::Int,
                actual: value.kind(),
            }),
        }
    }

    pub fn get_float(&self, name: &str) -> Result<f64, CvarError> {
        match self.value(name)? {
            CvarValue::Float(value) => Ok(value),
            value => Err(CvarError::TypeMismatch {
                name: name.to_string(),
                expected: CvarType::Float,
                actual: value.kind(),
            }),
        }
    }

    pub fn get_string(&self, name: &str) -> Result<String, CvarError> {
        match self.value(name)? {
            CvarValue::String(value) => Ok(value),
            value => Err(CvarError::TypeMismatch {
                name: name.to_string(),
                expected: CvarType::String,
                actual: value.kind(),
            }),
        }
    }

    /// Set a typed value; returns true when the stored value changed.
    pub fn set(&self, name: &str, value: CvarValue) -> Result<bool, CvarError> {
        let mut state = self.state.write();
        let entry = state
            .vars
            .get_mut(name)
            .ok_or_else(|| CvarError::UnknownCvar(name.to_string()))?;
        if entry.descriptor.flags.contains(CvarFlags::READ_ONLY) {
            return Err(CvarError::ReadOnly(name.to_string()));
        }
        let kind = entry.descriptor.default.kind();
        if value.kind() != kind {
            return Err(CvarError::TypeMismatch {
                name: name.to_string(),
                expected: kind,
                actual: value.kind(),
            });
        }
        if !value.is_valid() {
            return Err(CvarError::InvalidValue {
                name: name.to_string(),
                kind,
                message: "float must be finite".into(),
            });
        }
        if entry.value == value {
            return Ok(false);
        }
        let old = std::mem::replace(&mut entry.value, value.clone());
        state.pending_changes.push(CvarChange {
            name: name.to_string(),
            old,
            new: value,
        });
        Ok(true)
    }

    /// Parse console text according to the registered CVar type and set it.
    pub fn set_text(&self, name: &str, text: &str) -> Result<bool, CvarError> {
        let kind = self.descriptor(name)?.default.kind();
        let value = kind
            .parse(text)
            .map_err(|message| CvarError::InvalidValue {
                name: name.to_string(),
                kind,
                message,
            })?;
        self.set(name, value)
    }

    /// Reset a writable CVar to its declared default.
    pub fn reset(&self, name: &str) -> Result<bool, CvarError> {
        let default = self.descriptor(name)?.default;
        self.set(name, default)
    }

    /// Drain queued changes for dispatch on the owning thread/safe point.
    pub fn take_changes(&self) -> Vec<CvarChange> {
        let mut state = self.state.write();
        std::mem::take(&mut state.pending_changes)
    }

    /// Subscribe to changes for one CVar (`Some(name)`) or all CVars (`None`).
    pub fn subscribe<F>(&self, name: Option<&str>, listener: F) -> CvarSubscriptionId
    where
        F: Fn(&CvarChange) + Send + Sync + 'static,
    {
        let mut state = self.state.write();
        let id = state.next_subscription_id;
        state.next_subscription_id = state.next_subscription_id.saturating_add(1);
        state.subscriptions.insert(
            id,
            CvarSubscription {
                name: name.map(str::to_string),
                listener: Arc::new(listener),
            },
        );
        CvarSubscriptionId(id)
    }

    pub fn unsubscribe(&self, id: CvarSubscriptionId) -> bool {
        self.state.write().subscriptions.remove(&id.0).is_some()
    }

    pub fn subscription_count(&self) -> usize {
        self.state.read().subscriptions.len()
    }

    /// Dispatch queued changes to subscribers without holding the registry lock.
    ///
    /// Call this only on the owning thread/safe point. Changes queued by a
    /// listener are left for the next dispatch call.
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
        let vars = state
            .vars
            .iter()
            .map(|(name, entry)| {
                (
                    name.clone(),
                    CvarEntry {
                        descriptor: entry.descriptor.clone(),
                        value: entry.value.clone(),
                    },
                )
            })
            .collect();
        Self {
            state: RwLock::new(CvarState {
                vars,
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

pub(crate) fn is_qualified_name(name: &str) -> bool {
    let segments: Vec<&str> = name.split('.').collect();
    if segments.len() < 2 {
        return false;
    }
    segments.iter().all(|segment| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    })
}
