//! JSON persistence and platform storage binding for versioned settings documents

use resonate_platform::{PlatformError, StorageLocation, StorageManager, StorageRole};

use thiserror::Error;

use crate::settings::{
    SettingError, SettingLayer, SettingScope, SettingsApplyReport, SettingsRegistry,
};
use crate::settings_migration::{SettingsDocument, SettingsMigrationError, SettingsMigrator};

/// Errors from loading, saving, migrating, or applying persisted settings.
#[derive(Debug, Error)]
pub enum SettingsStoreError {
    #[error(transparent)]
    Storage(#[from] PlatformError),
    #[error("invalid settings document: {0}")]
    Format(String),
    #[error(transparent)]
    Migration(#[from] SettingsMigrationError),
    #[error(transparent)]
    Apply(#[from] SettingError),
}

/// Outcome of loading a settings store into a registry.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsLoadReport {
    pub found: bool,
    pub original_version: u32,
    pub migrated_version: u32,
    pub applied: SettingsApplyReport,
}

/// Persisted settings file bound to one platform storage role and relative path.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    storage: StorageManager,
    role: StorageRole,
    relative_path: String,
}

impl SettingsStore {
    pub fn new(
        storage: StorageManager,
        role: StorageRole,
        relative_path: impl Into<String>,
    ) -> Self {
        Self {
            storage,
            role,
            relative_path: relative_path.into(),
        }
    }

    pub fn storage(&self) -> &StorageManager {
        &self.storage
    }

    pub fn role(&self) -> StorageRole {
        self.role
    }

    pub fn relative_path(&self) -> &str {
        &self.relative_path
    }

    pub fn location(&self) -> Result<&StorageLocation, PlatformError> {
        self.storage.location(self.role)
    }

    /// Load and parse the raw settings document without migrating it.
    pub fn load_raw(&self) -> Result<Option<SettingsDocument>, SettingsStoreError> {
        let Some(bytes) = self.storage.read_optional(self.role, &self.relative_path)? else {
            return Ok(None);
        };
        let text = String::from_utf8(bytes).map_err(|error| {
            SettingsStoreError::Format(format!("document is not UTF-8: {error}"))
        })?;
        let document: SettingsDocument = serde_json::from_str(&text)
            .map_err(|error| SettingsStoreError::Format(error.to_string()))?;
        Ok(Some(document))
    }

    /// Load, migrate to `migrator.target_version()`, and return `None` if absent.
    pub fn load_migrated(
        &self,
        migrator: &SettingsMigrator,
    ) -> Result<Option<SettingsDocument>, SettingsStoreError> {
        let Some(document) = self.load_raw()? else {
            return Ok(None);
        };
        Ok(Some(migrator.migrate(document)?))
    }

    /// Serialize a settings document to JSON and atomically replace the store file.
    pub fn save(
        &self,
        document: &SettingsDocument,
    ) -> Result<std::path::PathBuf, SettingsStoreError> {
        let json = serde_json::to_string_pretty(document)
            .map_err(|error| SettingsStoreError::Format(error.to_string()))?;
        let path = self.storage.atomic_write(
            self.role,
            &self.relative_path,
            format!("{json}\n").as_bytes(),
        )?;
        Ok(path)
    }

    /// Export one registry layer and save it, optionally restricted to one scope.
    pub fn save_layer(
        &self,
        registry: &SettingsRegistry,
        layer: SettingLayer,
        version: u32,
        scope: Option<SettingScope>,
    ) -> Result<std::path::PathBuf, SettingsStoreError> {
        let document = match scope {
            Some(scope) => registry.export_document_for_scope(version, layer, scope),
            None => registry.export_document(version, layer),
        };
        self.save(&document)
    }

    /// Load, migrate, validate, and apply a persisted settings file into `layer`.
    pub fn load_and_apply(
        &self,
        registry: &SettingsRegistry,
        layer: SettingLayer,
        migrator: &SettingsMigrator,
    ) -> Result<SettingsLoadReport, SettingsStoreError> {
        let Some(document) = self.load_raw()? else {
            return Ok(SettingsLoadReport {
                found: false,
                original_version: 0,
                migrated_version: 0,
                applied: SettingsApplyReport {
                    applied: 0,
                    changed: 0,
                },
            });
        };
        let original_version = document.version;
        let migrated = migrator.migrate(document)?;
        let applied = registry.apply_document(layer, &migrated)?;
        Ok(SettingsLoadReport {
            found: true,
            original_version,
            migrated_version: migrated.version,
            applied,
        })
    }
}
