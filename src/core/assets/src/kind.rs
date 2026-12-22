//! Semantic asset kind registry and record validation.

use std::collections::BTreeMap;

use crate::{
    AssetCatalog, AssetError, AssetFormatRegistry, AssetRecord, RAW_FILE_FORMAT, RAW_FILE_KIND,
    is_reserved_builtin_id, validate_kind_id,
};

/// Declarative description of one semantic asset kind and runtime handler category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetKindDescriptor {
    pub id: String,
    pub contract_version: u32,
    formats: Vec<String>,
}

impl AssetKindDescriptor {
    pub fn new(id: impl Into<String>, contract_version: u32) -> Self {
        Self {
            id: id.into(),
            contract_version,
            formats: Vec::new(),
        }
    }

    /// Restrict this semantic kind to specific payload/container format IDs.
    pub fn with_format(mut self, format_id: impl Into<String>) -> Self {
        let format_id = format_id.into();
        if !self.formats.contains(&format_id) {
            self.formats.push(format_id);
        }
        self
    }

    pub fn with_formats<I>(mut self, formats: I) -> Self
    where
        I: IntoIterator<Item = String>,
    {
        for format_id in formats {
            if !self.formats.contains(&format_id) {
                self.formats.push(format_id);
            }
        }
        self
    }

    pub fn formats(&self) -> &[String] {
        &self.formats
    }

    pub fn supports_format(&self, format_id: &str) -> bool {
        self.formats.is_empty() || self.formats.iter().any(|item| item == format_id)
    }
}

/// Registry of semantic cooked asset kinds.
#[derive(Debug, Clone, Default)]
pub struct AssetKindRegistry {
    kinds: BTreeMap<String, AssetKindDescriptor>,
}

impl AssetKindRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, descriptor: AssetKindDescriptor) -> Result<(), AssetError> {
        if is_reserved_builtin_id(&descriptor.id) {
            return Err(AssetError::ReservedNamespace(descriptor.id));
        }
        self.register_inner(descriptor)
    }

    /// Register an engine built-in kind under the reserved `resonate.` namespace.
    pub fn register_builtin(&mut self, descriptor: AssetKindDescriptor) -> Result<(), AssetError> {
        self.register_inner(descriptor)
    }

    fn register_inner(&mut self, descriptor: AssetKindDescriptor) -> Result<(), AssetError> {
        validate_kind_id(&descriptor.id)?;
        if descriptor.contract_version == 0 {
            return Err(AssetError::InvalidAssetKind(format!(
                "asset kind '{}' contract version must be greater than zero",
                descriptor.id
            )));
        }
        for format_id in &descriptor.formats {
            validate_kind_id(format_id)?;
        }
        if self.kinds.contains_key(&descriptor.id) {
            return Err(AssetError::InvalidAssetKind(format!(
                "duplicate asset kind '{}'",
                descriptor.id
            )));
        }
        self.kinds.insert(descriptor.id.clone(), descriptor);
        Ok(())
    }

    pub fn unregister(&mut self, id: &str) -> Option<AssetKindDescriptor> {
        self.kinds.remove(id)
    }

    pub fn get(&self, id: &str) -> Option<&AssetKindDescriptor> {
        self.kinds.get(id)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.kinds.contains_key(id)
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
            .ok_or_else(|| AssetError::UnknownKind(record.kind.clone()))?;
        if !descriptor.supports_format(&record.format) {
            return Err(AssetError::FormatNotSupportedByKind {
                kind: record.kind.clone(),
                format: record.format.clone(),
            });
        }
        Ok(())
    }

    /// Validate semantic kinds and format ownership for every catalog record.
    pub fn validate_catalog(&self, catalog: &AssetCatalog) -> Result<(), AssetError> {
        for record in catalog.iter() {
            self.validate_record(record)?;
        }
        Ok(())
    }

    /// Validate records against both semantic kind and payload format registries.
    pub fn validate_catalog_with_formats(
        &self,
        catalog: &AssetCatalog,
        formats: &AssetFormatRegistry,
    ) -> Result<(), AssetError> {
        self.validate_catalog(catalog)?;
        formats.validate_catalog(catalog)
    }
}

/// Kind descriptor for arbitrary opaque raw files.
pub fn raw_file_kind_descriptor() -> AssetKindDescriptor {
    AssetKindDescriptor::new(RAW_FILE_KIND, 1).with_format(RAW_FILE_FORMAT)
}

/// Register the built-in opaque raw file kind.
pub fn register_raw_file_kind(registry: &mut AssetKindRegistry) -> Result<(), AssetError> {
    registry.register_builtin(raw_file_kind_descriptor())
}

/// Register both the opaque raw file kind and its payload format.
pub fn register_raw_file_types(
    kinds: &mut AssetKindRegistry,
    formats: &mut AssetFormatRegistry,
) -> Result<(), AssetError> {
    register_raw_file_kind(kinds)?;
    crate::register_raw_file_format(formats)?;
    Ok(())
}
