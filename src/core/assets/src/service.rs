//! Unified asset service facade over ContentStore, kind/format registries, and materialization.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use resonate_task::TaskRuntime;

use crate::{
    AssetCache, AssetCatalog, AssetError, AssetFormatDescriptor, AssetFormatRegistry, AssetId,
    AssetKindRegistry, AssetScope, BlobStore, CatalogCompatibility, CatalogFile, CatalogRevision,
    ContentVolume, DecodedAsset, LoadedAsset, MountId, RawVolume,
};

/// Result of materializing a cooked asset as a real file for plugins or libraries
/// that require a filesystem path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterializedAsset {
    pub asset_id: AssetId,
    pub format_id: String,
    pub path: PathBuf,
}

/// Shared asset facade: mounts catalogs, loads raw/decoded assets, manages scopes,
/// and materializes opaque or cooked bytes to cache files.
pub struct AssetService {
    store: crate::ContentStore,
    materialize_root: Option<PathBuf>,
}

impl std::fmt::Debug for AssetService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssetService")
            .field("store", &self.store)
            .field("materialize_root", &self.materialize_root)
            .finish()
    }
}

impl AssetService {
    pub fn new(kinds: AssetKindRegistry, formats: AssetFormatRegistry) -> Self {
        Self {
            store: crate::ContentStore::new()
                .with_kind_registry(kinds)
                .with_format_registry(formats),
            materialize_root: None,
        }
    }

    pub fn with_compatibility(mut self, compatibility: CatalogCompatibility) -> Self {
        self.store.set_compatibility(compatibility);
        self
    }

    pub fn with_materialize_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.materialize_root = Some(root.into());
        self
    }

    pub fn set_materialize_root(&mut self, root: impl Into<PathBuf>) {
        self.materialize_root = Some(root.into());
    }

    pub fn materialize_root(&self) -> Option<&Path> {
        self.materialize_root.as_deref()
    }

    pub fn content_store(&self) -> &crate::ContentStore {
        &self.store
    }

    pub fn content_store_mut(&mut self) -> &mut crate::ContentStore {
        &mut self.store
    }

    pub fn kind_registry(&self) -> &AssetKindRegistry {
        self.store.kind_registry()
    }

    pub fn format_registry(&self) -> &AssetFormatRegistry {
        self.store.format_registry()
    }

    pub fn mount(
        &mut self,
        volume: Arc<dyn ContentVolume>,
        catalog: AssetCatalog,
        priority: i32,
    ) -> Result<MountId, AssetError> {
        self.store.mount(volume, Arc::new(catalog), priority)
    }

    pub fn mount_catalog_file(
        &mut self,
        volume: Arc<dyn ContentVolume>,
        catalog_file: CatalogFile,
        priority: i32,
    ) -> Result<MountId, AssetError> {
        self.mount(volume, catalog_file.to_catalog(), priority)
    }

    /// Mount a content root using an explicit catalog path and its blob volume.
    ///
    /// Multiple content roots and catalogs (for example base content and DLC
    /// content) can be mounted with different priorities; no `catalog.rscat`
    /// filename is assumed.
    pub fn mount_content(
        &mut self,
        content: &BlobStore,
        catalog_path: impl AsRef<Path>,
        priority: i32,
    ) -> Result<MountId, AssetError> {
        let catalog = CatalogFile::read_from_path(catalog_path)?;
        self.mount_catalog_file(content.volume(), catalog, priority)
    }

    /// Mount a catalog snapshot decoded from embedded bytes with an embedded content volume.
    ///
    /// Build tools can emit `<catalog>.rscat` bytes plus a chunk volume so a runtime can ship
    /// built-in fallback content without a cooked content directory on disk.
    pub fn mount_embedded(
        &mut self,
        volume: Arc<dyn ContentVolume>,
        catalog_bytes: &[u8],
        priority: i32,
    ) -> Result<MountId, AssetError> {
        let catalog = CatalogFile::decode(catalog_bytes)?;
        self.mount(volume, catalog.to_catalog(), priority)
    }

    /// Mount a raw directory volume and its catalog file.
    pub fn mount_raw_directory(
        &mut self,
        root: impl AsRef<Path>,
        catalog_path: impl AsRef<Path>,
        priority: i32,
    ) -> Result<MountId, AssetError> {
        let catalog = CatalogFile::read_from_path(catalog_path)?.to_catalog();
        let volume: Arc<dyn ContentVolume> = Arc::new(RawVolume::new(root.as_ref()));
        self.mount(volume, catalog, priority)
    }

    /// Atomically replace a mounted catalog and return the recorded revision.
    ///
    /// The replacement must be compatible and carry a strictly greater
    /// generation than the currently mounted catalog. Previously loaded assets
    /// and in-flight requests keep their captured generation.
    pub fn replace_catalog(
        &mut self,
        mount_id: MountId,
        catalog: AssetCatalog,
    ) -> Result<Option<CatalogRevision>, AssetError> {
        self.store
            .replace_catalog_with_revision(mount_id, Arc::new(catalog))
    }

    /// Replace a mounted catalog from a decoded catalog file.
    pub fn replace_catalog_file(
        &mut self,
        mount_id: MountId,
        catalog_file: CatalogFile,
    ) -> Result<Option<CatalogRevision>, AssetError> {
        self.replace_catalog(mount_id, catalog_file.to_catalog())
    }

    /// Read a catalog file from disk and atomically replace a mounted catalog.
    pub fn replace_catalog_from_path(
        &mut self,
        mount_id: MountId,
        catalog_path: impl AsRef<Path>,
    ) -> Result<Option<CatalogRevision>, AssetError> {
        let catalog_file = CatalogFile::read_from_path(catalog_path)?;
        self.replace_catalog_file(mount_id, catalog_file)
    }

    /// Replace a mounted catalog and prune cached loads from superseded generations.
    pub fn replace_catalog_pruning_cache(
        &mut self,
        mount_id: MountId,
        catalog: AssetCatalog,
        cache: &AssetCache,
    ) -> Result<Option<CatalogRevision>, AssetError> {
        self.store
            .replace_catalog_with_revision_pruning_cache(mount_id, Arc::new(catalog), cache)
    }

    /// Latest recorded revision for a mount, if its catalog was replaced.
    pub fn latest_revision(&self, mount_id: MountId) -> Option<&CatalogRevision> {
        self.store.latest_revision(mount_id)
    }

    pub fn resolve_record(
        &self,
        asset_id: AssetId,
    ) -> Result<Option<crate::ResolvedRecord>, AssetError> {
        self.store.resolve_record(asset_id)
    }

    /// Load raw asset bytes without requiring a format or kind decoder.
    pub fn load_raw(&self, asset_id: AssetId) -> Result<LoadedAsset, AssetError> {
        self.store.load_asset(asset_id)
    }

    /// Load and decode an asset through its registered format codec and semantic kind.
    pub fn load_decoded(&self, asset_id: AssetId) -> Result<DecodedAsset, AssetError> {
        self.store.load_decoded_asset(asset_id)
    }

    pub fn load_raw_cached(
        &self,
        cache: &AssetCache,
        asset_id: AssetId,
    ) -> Result<Arc<LoadedAsset>, AssetError> {
        self.store.load_asset_cached(cache, asset_id)
    }

    pub fn load_raw_async(
        &self,
        tasks: &TaskRuntime,
        asset_id: AssetId,
    ) -> Result<crate::AssetLoadRequest, AssetError> {
        self.store.load_asset_async(tasks, asset_id)
    }

    pub fn create_scope(
        &mut self,
        tasks: &TaskRuntime,
        roots: &[AssetId],
    ) -> Result<AssetScope, AssetError> {
        self.store.create_scope(tasks, roots)
    }

    pub fn release_scope(&mut self, scope: &AssetScope) -> bool {
        self.store.release_scope(scope)
    }

    pub fn pin_asset(&mut self, asset_id: AssetId) -> Result<u32, AssetError> {
        self.store.pin_asset(asset_id)
    }

    pub fn unpin_asset(&mut self, asset_id: AssetId) -> u32 {
        self.store.unpin_asset(asset_id)
    }

    /// Detect a format from a loose file's magic bytes and optional extension hint.
    pub fn detect_format(
        &self,
        bytes: &[u8],
        extension_hint: Option<&str>,
    ) -> Option<&AssetFormatDescriptor> {
        self.store.format_registry().detect(bytes, extension_hint)
    }

    /// Materialize an asset into the configured cache root with its canonical extension.
    pub fn materialize(&self, asset_id: AssetId) -> Result<MaterializedAsset, AssetError> {
        let root = self
            .materialize_root
            .as_ref()
            .ok_or_else(|| AssetError::Io {
                path: String::new(),
                message: "asset materialize root is not configured".to_string(),
            })?;
        self.materialize_into(asset_id, root)
    }

    /// Materialize an asset into an explicit directory and return the stable path.
    pub fn materialize_into(
        &self,
        asset_id: AssetId,
        root: impl AsRef<Path>,
    ) -> Result<MaterializedAsset, AssetError> {
        let root = root.as_ref();
        let record = self
            .resolve_record(asset_id)?
            .ok_or_else(|| AssetError::NotFound(format!("asset {}", asset_id.0)))?
            .record;
        let descriptor = self
            .format_registry()
            .get(&record.format)
            .ok_or_else(|| AssetError::UnknownFormat(record.format.clone()))?;
        let extension = descriptor
            .canonical_extension
            .clone()
            .unwrap_or_else(|| "bin".to_string());
        let loaded = self.load_raw(asset_id)?;
        let hash = crate::ContentHash::hash(&loaded.bytes);
        let directory = root.join(asset_id.0.to_string());
        let path = directory.join(format!("{}.{}", hash.to_hex(), extension));
        let needs_write = match fs::metadata(&path) {
            Ok(metadata) => metadata.len() != loaded.bytes.len() as u64,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => {
                return Err(AssetError::Io {
                    path: path.display().to_string(),
                    message: error.to_string(),
                });
            }
        };
        if needs_write {
            crate::atomic::write_atomic(&path, &loaded.bytes)?;
        }
        Ok(MaterializedAsset {
            asset_id,
            format_id: record.format,
            path,
        })
    }
}
