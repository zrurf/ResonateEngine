use std::collections::BTreeMap;

use crate::{AssetError, AssetId, ContentHash};

/// Dependency strength of one asset record reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssetDependencyKind {
    Strong,
    Optional,
    Weak,
}

/// One cooked asset dependency entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AssetDependency {
    pub asset_id: AssetId,
    pub kind: AssetDependencyKind,
}

/// Immutable-style runtime record describing one cooked asset product.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRecord {
    pub id: AssetId,
    pub kind: String,
    pub format: String,
    pub format_version: u32,
    pub chunks: Vec<ContentHash>,
    pub size_hint: u64,
    pub dependencies: Vec<AssetDependency>,
}

/// Compatibility metadata carried by a catalog snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogCompatibility {
    pub format_version: u32,
    pub engine_version: Option<String>,
    pub target_platform: Option<String>,
}

impl Default for CatalogCompatibility {
    fn default() -> Self {
        Self {
            format_version: 1,
            engine_version: None,
            target_platform: None,
        }
    }
}

impl CatalogCompatibility {
    pub fn new(format_version: u32) -> Self {
        Self {
            format_version,
            ..Self::default()
        }
    }

    pub fn with_engine_version(mut self, version: impl Into<String>) -> Self {
        self.engine_version = Some(version.into());
        self
    }

    pub fn with_target_platform(mut self, platform: impl Into<String>) -> Self {
        self.target_platform = Some(platform.into());
        self
    }

    /// Check catalog compatibility against the host expectation.
    ///
    /// `None` host fields mean the host does not constrain that dimension;
    /// `"any"` in either platform field matches every platform.
    pub fn validate_against(&self, host: &CatalogCompatibility) -> Result<(), AssetError> {
        if self.format_version != host.format_version {
            return Err(AssetError::CatalogIncompatible(format!(
                "catalog format version {} does not match host format version {}",
                self.format_version, host.format_version
            )));
        }
        if let (Some(catalog_engine), Some(host_engine)) =
            (&self.engine_version, &host.engine_version)
            && catalog_engine != host_engine
        {
            return Err(AssetError::CatalogIncompatible(format!(
                "catalog engine version '{catalog_engine}' does not match host '{host_engine}'"
            )));
        }
        if let (Some(catalog_platform), Some(host_platform)) =
            (&self.target_platform, &host.target_platform)
            && catalog_platform != "any"
            && host_platform != "any"
            && catalog_platform != host_platform
        {
            return Err(AssetError::CatalogIncompatible(format!(
                "catalog target platform '{catalog_platform}' does not match host '{host_platform}'"
            )));
        }
        Ok(())
    }
}

/// Kind of content change for one asset between two catalog generations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssetChangeKind {
    Added,
    Updated,
    Removed,
}

/// Asset-level differences between two catalog generations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetCatalogDiff {
    pub added: Vec<AssetId>,
    pub updated: Vec<AssetId>,
    pub removed: Vec<AssetId>,
}

impl AssetCatalogDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.updated.is_empty() && self.removed.is_empty()
    }

    pub fn len(&self) -> usize {
        self.added.len() + self.updated.len() + self.removed.len()
    }

    /// Change classification for one asset, if it changed at all.
    pub fn change_for(&self, asset_id: AssetId) -> Option<AssetChangeKind> {
        if self.added.contains(&asset_id) {
            Some(AssetChangeKind::Added)
        } else if self.updated.contains(&asset_id) {
            Some(AssetChangeKind::Updated)
        } else if self.removed.contains(&asset_id) {
            Some(AssetChangeKind::Removed)
        } else {
            None
        }
    }
}

/// Snapshot of asset records for one catalog generation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetCatalog {
    generation: u64,
    entries: BTreeMap<AssetId, AssetRecord>,
    compatibility: CatalogCompatibility,
}

impl AssetCatalog {
    pub fn new(generation: u64) -> Self {
        Self {
            generation,
            entries: BTreeMap::new(),
            compatibility: CatalogCompatibility::default(),
        }
    }

    pub fn with_compatibility(generation: u64, compatibility: CatalogCompatibility) -> Self {
        Self {
            generation,
            entries: BTreeMap::new(),
            compatibility,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn compatibility(&self) -> &CatalogCompatibility {
        &self.compatibility
    }

    pub fn insert(&mut self, record: AssetRecord) -> Option<AssetRecord> {
        self.entries.insert(record.id, record)
    }

    pub fn remove(&mut self, id: AssetId) -> Option<AssetRecord> {
        self.entries.remove(&id)
    }

    pub fn get(&self, id: AssetId) -> Option<&AssetRecord> {
        self.entries.get(&id)
    }

    pub fn contains(&self, id: AssetId) -> bool {
        self.entries.contains_key(&id)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &AssetRecord> {
        self.entries.values()
    }

    /// Compute asset-level changes from `self` to `next`.
    ///
    /// Records only present in `self` are reported as removed, records with a
    /// different descriptor as updated, and records only present in `next` as
    /// added. Asset ids are ordered ascending inside each list.
    pub fn diff(&self, next: &AssetCatalog) -> AssetCatalogDiff {
        let mut diff = AssetCatalogDiff::default();
        for (asset_id, record) in &self.entries {
            match next.entries.get(asset_id) {
                None => diff.removed.push(*asset_id),
                Some(next_record) if next_record != record => diff.updated.push(*asset_id),
                Some(_) => {}
            }
        }
        for asset_id in next.entries.keys() {
            if !self.entries.contains_key(asset_id) {
                diff.added.push(*asset_id);
            }
        }
        diff
    }
}
