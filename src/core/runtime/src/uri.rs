//! URI scheme registry and resolver contract

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use thiserror::Error;

use crate::extensions::ExtensionLifecycle;

/// Scheme-specific URI parser and resolver.
pub trait UriSchemeResolver: Send + Sync {
    /// Resolve a URI belonging to this scheme to its target representation.
    fn resolve(&self, uri: &str) -> Result<String, String>;
}

/// Errors from URI scheme registration or resolution.
#[derive(Debug, Error)]
pub enum UriSchemeError {
    #[error("URI scheme registry is frozen")]
    Frozen,
    #[error("invalid URI scheme '{0}'")]
    InvalidScheme(String),
    #[error("URI scheme '{0}' has an empty source")]
    InvalidSource(String),
    #[error("URI scheme '{scheme}' is already registered by '{existing_source}'")]
    DuplicateScheme {
        scheme: String,
        existing_source: String,
    },
    #[error("URI has no valid scheme prefix: '{0}'")]
    MissingScheme(String),
    #[error("unknown URI scheme '{0}'")]
    UnknownScheme(String),
    #[error("URI scheme '{scheme}' resolver failed: {message}")]
    ResolverFailed { scheme: String, message: String },
}

/// Registration metadata and resolver for one URI scheme.
pub struct UriSchemeRegistration {
    pub scheme: String,
    pub description: String,
    pub source: String,
    pub lifecycle: ExtensionLifecycle,
    pub resolver: Arc<dyn UriSchemeResolver>,
}

impl UriSchemeRegistration {
    pub fn new(scheme: impl Into<String>, resolver: Arc<dyn UriSchemeResolver>) -> Self {
        Self {
            scheme: scheme.into(),
            description: String::new(),
            source: String::new(),
            lifecycle: ExtensionLifecycle::Engine,
            resolver,
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    pub fn with_lifecycle(mut self, lifecycle: ExtensionLifecycle) -> Self {
        self.lifecycle = lifecycle;
        self
    }
}

impl fmt::Debug for UriSchemeRegistration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UriSchemeRegistration")
            .field("scheme", &self.scheme)
            .field("description", &self.description)
            .field("source", &self.source)
            .field("lifecycle", &self.lifecycle)
            .finish_non_exhaustive()
    }
}

/// Metadata for a registered URI scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UriSchemeInfo {
    pub scheme: String,
    pub description: String,
    pub source: String,
    pub lifecycle: ExtensionLifecycle,
}

struct UriSchemeEntry {
    description: String,
    source: String,
    lifecycle: ExtensionLifecycle,
    resolver: Arc<dyn UriSchemeResolver>,
}

/// Frozen-able registry of URI schemes and their resolvers.
pub struct UriSchemeRegistry {
    schemes: BTreeMap<String, UriSchemeEntry>,
    frozen: bool,
}

impl Default for UriSchemeRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for UriSchemeRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UriSchemeRegistry")
            .field("schemes", &self.schemes.keys().collect::<Vec<_>>())
            .field("frozen", &self.frozen)
            .finish()
    }
}

impl Clone for UriSchemeRegistry {
    fn clone(&self) -> Self {
        let schemes = self
            .schemes
            .iter()
            .map(|(scheme, entry)| {
                (
                    scheme.clone(),
                    UriSchemeEntry {
                        description: entry.description.clone(),
                        source: entry.source.clone(),
                        lifecycle: entry.lifecycle,
                        resolver: entry.resolver.clone(),
                    },
                )
            })
            .collect();
        Self {
            schemes,
            frozen: self.frozen,
        }
    }
}

impl UriSchemeRegistry {
    pub fn new() -> Self {
        Self {
            schemes: BTreeMap::new(),
            frozen: false,
        }
    }

    /// Register a scheme; scheme names are validated and normalized to lowercase.
    pub fn register(&mut self, registration: UriSchemeRegistration) -> Result<(), UriSchemeError> {
        if self.frozen {
            return Err(UriSchemeError::Frozen);
        }
        let scheme = normalize_scheme(&registration.scheme)
            .ok_or_else(|| UriSchemeError::InvalidScheme(registration.scheme.clone()))?;
        if registration.source.trim().is_empty() {
            return Err(UriSchemeError::InvalidSource(scheme));
        }
        if let Some(existing) = self.schemes.get(&scheme) {
            return Err(UriSchemeError::DuplicateScheme {
                scheme,
                existing_source: existing.source.clone(),
            });
        }
        self.schemes.insert(
            scheme,
            UriSchemeEntry {
                description: registration.description,
                source: registration.source,
                lifecycle: registration.lifecycle,
                resolver: registration.resolver,
            },
        );
        Ok(())
    }

    pub fn resolve(&self, uri: &str) -> Result<String, UriSchemeError> {
        let scheme = extract_uri_scheme(uri)
            .and_then(normalize_scheme)
            .ok_or_else(|| UriSchemeError::MissingScheme(uri.to_string()))?;
        let entry = self
            .schemes
            .get(&scheme)
            .ok_or_else(|| UriSchemeError::UnknownScheme(scheme.clone()))?;
        entry
            .resolver
            .resolve(uri)
            .map_err(|message| UriSchemeError::ResolverFailed { scheme, message })
    }

    pub fn contains(&self, scheme: &str) -> bool {
        normalize_scheme(scheme)
            .map(|scheme| self.schemes.contains_key(&scheme))
            .unwrap_or(false)
    }

    pub fn info(&self, scheme: &str) -> Option<UriSchemeInfo> {
        let scheme = normalize_scheme(scheme)?;
        self.schemes.get(&scheme).map(|entry| UriSchemeInfo {
            scheme,
            description: entry.description.clone(),
            source: entry.source.clone(),
            lifecycle: entry.lifecycle,
        })
    }

    /// Registered scheme metadata ordered by normalized scheme name.
    pub fn schemes(&self) -> Vec<UriSchemeInfo> {
        self.schemes
            .iter()
            .map(|(scheme, entry)| UriSchemeInfo {
                scheme: scheme.clone(),
                description: entry.description.clone(),
                source: entry.source.clone(),
                lifecycle: entry.lifecycle,
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.schemes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.schemes.is_empty()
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

fn is_scheme_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.')
}

fn normalize_scheme(scheme: &str) -> Option<String> {
    let mut bytes = scheme.bytes();
    let first = bytes.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if !bytes.all(is_scheme_char) {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

fn extract_uri_scheme(uri: &str) -> Option<&str> {
    let (scheme, _) = uri.split_once(':')?;
    if scheme.is_empty() {
        return None;
    }
    Some(scheme)
}
