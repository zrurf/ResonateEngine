//! Versioned persisted settings documents and explicit migration chains

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::settings::SettingValue;

/// Persisted settings snapshot with a schema version owned by the application/platform.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsDocument {
    pub version: u32,
    pub values: BTreeMap<String, SettingValue>,
}

impl SettingsDocument {
    pub fn new(version: u32) -> Self {
        Self {
            version,
            values: BTreeMap::new(),
        }
    }

    pub fn with_value(mut self, name: impl Into<String>, value: SettingValue) -> Self {
        self.values.insert(name.into(), value);
        self
    }
}

/// Error returned by a migration step.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SettingsMigrationError {
    #[error("settings migration registry is frozen")]
    Frozen,
    #[error("invalid settings migration {from} -> {to}: {reason}")]
    InvalidStep { from: u32, to: u32, reason: String },
    #[error("duplicate settings migration starting at version {0}")]
    DuplicateFrom(u32),
    #[error("no settings migration path from version {from} to {target}")]
    MissingPath { from: u32, target: u32 },
    #[error("settings version {found} is newer than supported version {supported}")]
    FutureVersion { found: u32, supported: u32 },
    #[error("settings migration {from} -> {to} failed: {message}")]
    MigrationFailed { from: u32, to: u32, message: String },
}

type MigrationFn =
    Box<dyn Fn(&mut BTreeMap<String, SettingValue>) -> Result<(), String> + Send + Sync>;

/// One explicit version-to-version settings migration step.
pub struct SettingsMigration {
    pub from_version: u32,
    pub to_version: u32,
    apply: MigrationFn,
}

impl fmt::Debug for SettingsMigration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingsMigration")
            .field("from_version", &self.from_version)
            .field("to_version", &self.to_version)
            .finish_non_exhaustive()
    }
}

impl SettingsMigration {
    pub fn new<F>(from_version: u32, to_version: u32, apply: F) -> Self
    where
        F: Fn(&mut BTreeMap<String, SettingValue>) -> Result<(), String> + Send + Sync + 'static,
    {
        Self {
            from_version,
            to_version,
            apply: Box::new(apply),
        }
    }

    pub fn apply(&self, values: &mut BTreeMap<String, SettingValue>) -> Result<(), String> {
        (self.apply)(values)
    }
}

/// Frozen-able registry of explicit settings migrations targeting one current version.
pub struct SettingsMigrator {
    target_version: u32,
    migrations: BTreeMap<u32, SettingsMigration>,
    frozen: bool,
}

impl fmt::Debug for SettingsMigrator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingsMigrator")
            .field("target_version", &self.target_version)
            .field("steps", &self.migrations.keys().collect::<Vec<_>>())
            .field("frozen", &self.frozen)
            .finish()
    }
}

impl SettingsMigrator {
    pub fn new(target_version: u32) -> Self {
        Self {
            target_version,
            migrations: BTreeMap::new(),
            frozen: false,
        }
    }

    pub fn target_version(&self) -> u32 {
        self.target_version
    }

    pub fn register(&mut self, migration: SettingsMigration) -> Result<(), SettingsMigrationError> {
        if self.frozen {
            return Err(SettingsMigrationError::Frozen);
        }
        let from = migration.from_version;
        let to = migration.to_version;
        if from >= to {
            return Err(SettingsMigrationError::InvalidStep {
                from,
                to,
                reason: "from_version must be less than to_version".into(),
            });
        }
        if to > self.target_version || from >= self.target_version {
            return Err(SettingsMigrationError::InvalidStep {
                from,
                to,
                reason: format!(
                    "migration must move forward toward target version {}",
                    self.target_version
                ),
            });
        }
        if self.migrations.contains_key(&from) {
            return Err(SettingsMigrationError::DuplicateFrom(from));
        }
        self.migrations.insert(from, migration);
        Ok(())
    }

    pub fn freeze(&mut self) {
        self.frozen = true;
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// Migrate `document` to the target version using the registered chain.
    pub fn migrate(
        &self,
        mut document: SettingsDocument,
    ) -> Result<SettingsDocument, SettingsMigrationError> {
        if document.version > self.target_version {
            return Err(SettingsMigrationError::FutureVersion {
                found: document.version,
                supported: self.target_version,
            });
        }
        let mut guard = 0usize;
        while document.version < self.target_version {
            guard += 1;
            if guard > self.target_version as usize + 1 {
                return Err(SettingsMigrationError::MissingPath {
                    from: document.version,
                    target: self.target_version,
                });
            }
            let from = document.version;
            let Some(migration) = self.migrations.get(&from) else {
                return Err(SettingsMigrationError::MissingPath {
                    from,
                    target: self.target_version,
                });
            };
            let to = migration.to_version;
            migration
                .apply(&mut document.values)
                .map_err(|message| SettingsMigrationError::MigrationFailed { from, to, message })?;
            document.version = to;
        }
        Ok(document)
    }
}
