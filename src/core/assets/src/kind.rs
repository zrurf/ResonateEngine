//! Cooked asset kind registry and format-version validation.

use std::collections::BTreeMap;

use crate::{AssetCatalog, AssetError, AssetRecord};

/// Declarative description of one cooked asset kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetKindDescriptor {
    pub id: u64,
    pub name: String,
    pub format_version: u32,
    pub supports_streaming: bool,
    pub supports_random_access: bool,
}

impl AssetKindDescriptor {
    pub fn new(id: u64, name: impl Into<String>, format_version: u32) -> Self {
        Self {
            id,
            name: name.into(),
            format_version,
            supports_streaming: false,
            supports_random_access: false,
        }
    }

    pub fn with_streaming(mut self, supports: bool) -> Self {
        self.supports_streaming = supports;
        self
    }

    pub fn with_random_access(mut self, supports: bool) -> Self {
        self.supports_random_access = supports;
        self
    }
}

/// Registry of cooked asset kind descriptors.
#[derive(Debug, Clone, Default)]
pub struct AssetKindRegistry {
    kinds: BTreeMap<u64, AssetKindDescriptor>,
}

impl AssetKindRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, descriptor: AssetKindDescriptor) -> Result<(), AssetError> {
        if descriptor.name.trim().is_empty() {
            return Err(AssetError::InvalidAssetKind(
                "asset kind name must not be empty".to_string(),
            ));
        }
        if descriptor.format_version == 0 {
            return Err(AssetError::InvalidAssetKind(format!(
                "asset kind {} format version must be greater than zero",
                descriptor.id
            )));
        }
        if self.kinds.contains_key(&descriptor.id) {
            return Err(AssetError::InvalidAssetKind(format!(
                "duplicate asset kind {}",
                descriptor.id
            )));
        }
        self.kinds.insert(descriptor.id, descriptor);
        Ok(())
    }

    pub fn unregister(&mut self, id: u64) -> Option<AssetKindDescriptor> {
        self.kinds.remove(&id)
    }

    pub fn get(&self, id: u64) -> Option<&AssetKindDescriptor> {
        self.kinds.get(&id)
    }

    pub fn contains(&self, id: u64) -> bool {
        self.kinds.contains_key(&id)
    }

    pub fn kinds(&self) -> impl Iterator<Item = &AssetKindDescriptor> {
        self.kinds.values()
    }

    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    pub fn validate_record(&self, record: &AssetRecord) -> Result<(), AssetError> {
        let descriptor = self
            .kinds
            .get(&record.kind)
            .ok_or(AssetError::UnknownKind(record.kind))?;
        if record.format_version != descriptor.format_version {
            return Err(AssetError::UnsupportedFormatVersion {
                kind: record.kind,
                expected: descriptor.format_version,
                actual: record.format_version,
            });
        }
        Ok(())
    }

    pub fn validate_catalog(&self, catalog: &AssetCatalog) -> Result<(), AssetError> {
        for record in catalog.iter() {
            self.validate_record(record)?;
        }
        Ok(())
    }
}
