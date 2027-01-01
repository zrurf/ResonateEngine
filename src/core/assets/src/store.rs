use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use resonate_schemas::AssetHandle;
use resonate_task::{Priority, TaskRuntime};

use crate::cache::{AssetCache, AssetCacheKey};
use crate::loading::LoadShared;
use crate::loading::{
    AssetLoadRequest, finish_load, new_load_shared, read_asset_chunks, shared_is_done,
};
use crate::scope::{AssetScope, AssetScopeId};
use crate::{
    AssetCatalog, AssetCatalogDiff, AssetChangeKind, AssetDependencyKind, AssetError,
    AssetFormatRegistry, AssetHandleTable, AssetId, AssetKindRegistry, AssetRecord,
    CatalogCompatibility, ContentVolume, DecodedAsset, PayloadContainer,
};

/// Identifier of a mounted content layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MountId(pub u64);

/// Resolved record plus the mount/generation that supplied it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRecord {
    pub record: AssetRecord,
    pub mount_id: MountId,
    pub catalog_generation: u64,
}

/// Revision recorded when one mount's catalog is replaced.
///
/// `changes` lists asset ids added, updated or removed between the previous
/// and new catalog generations so consumers can decide what to reload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogRevision {
    pub mount_id: MountId,
    pub previous_generation: u64,
    pub new_generation: u64,
    pub changes: AssetCatalogDiff,
}

impl CatalogRevision {
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    pub fn change_for(&self, asset_id: AssetId) -> Option<AssetChangeKind> {
        self.changes.change_for(asset_id)
    }
}

/// Result of synchronously reading and verifying all chunks of an asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedAsset {
    pub record: AssetRecord,
    pub bytes: Vec<u8>,
    pub mount_id: MountId,
    pub catalog_generation: u64,
}

impl LoadedAsset {
    /// Validate the `.rasset` shell, check record metadata, and decode its payload format.
    pub fn decode_rasset(
        &self,
        kinds: &AssetKindRegistry,
        formats: &AssetFormatRegistry,
    ) -> Result<DecodedAsset, AssetError> {
        kinds.validate_record(&self.record)?;
        formats.validate_record(&self.record)?;
        let view = crate::decode_rasset(&self.bytes)?;
        if self.record.format != view.format_id {
            return Err(AssetError::AssetRecordMismatch(format!(
                "record format '{}' does not match container format '{}'",
                self.record.format, view.format_id
            )));
        }
        if self.record.format_version != view.format_version {
            return Err(AssetError::AssetRecordMismatch(format!(
                "record format version {} does not match container format version {}",
                self.record.format_version, view.format_version
            )));
        }
        let decoded = formats.decode_view(&view)?;
        Ok(AssetFormatRegistry::with_kind(decoded, &self.record.kind))
    }

    /// Decode according to the format's declared container strategy.
    pub fn decode(
        &self,
        kinds: &AssetKindRegistry,
        formats: &AssetFormatRegistry,
    ) -> Result<DecodedAsset, AssetError> {
        kinds.validate_record(&self.record)?;
        let descriptor = formats
            .get(&self.record.format)
            .ok_or_else(|| AssetError::UnknownFormat(self.record.format.clone()))?;
        formats.validate_record(&self.record)?;
        let decoded = match descriptor.container() {
            PayloadContainer::Rasset => return self.decode_rasset(kinds, formats),
            PayloadContainer::SelfDescribing => formats.decode_self_describing(
                &self.record.format,
                self.record.format_version,
                &self.bytes,
            )?,
            PayloadContainer::Opaque => formats.decode_opaque(
                &self.record.format,
                self.record.format_version,
                &self.bytes,
            )?,
        };
        Ok(AssetFormatRegistry::with_kind(decoded, &self.record.kind))
    }
}

struct Mount {
    volume: Arc<dyn ContentVolume>,
    catalog: Arc<AssetCatalog>,
    priority: i32,
}

struct CatalogSwap {
    previous: Arc<AssetCatalog>,
    current: Arc<AssetCatalog>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct LoadKey {
    mount_id: MountId,
    catalog_generation: u64,
    asset_id: AssetId,
}

/// Runtime content store: mount table, layered catalog resolution, chunk reads,
/// and non-owning asset handles.
#[derive(Default)]
pub struct ContentStore {
    mounts: BTreeMap<MountId, Mount>,
    revisions: BTreeMap<MountId, CatalogRevision>,
    next_mount_id: u64,
    handles: AssetHandleTable,
    scopes: BTreeMap<AssetScopeId, Vec<AssetId>>,
    scope_references: BTreeMap<AssetId, u32>,
    pins: BTreeMap<AssetId, u32>,
    next_scope_id: u64,
    in_flight: Mutex<BTreeMap<LoadKey, Arc<LoadShared>>>,
    kinds: AssetKindRegistry,
    formats: AssetFormatRegistry,
    compatibility: CatalogCompatibility,
}

impl std::fmt::Debug for ContentStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContentStore")
            .field("mounts", &self.mounts.len())
            .field("handles", &self.handles.len())
            .finish()
    }
}

impl ContentStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_kind_registry(mut self, registry: AssetKindRegistry) -> Self {
        self.kinds = registry;
        self
    }

    pub fn set_kind_registry(&mut self, registry: AssetKindRegistry) {
        self.kinds = registry;
    }

    pub fn kind_registry(&self) -> &AssetKindRegistry {
        &self.kinds
    }

    pub fn with_format_registry(mut self, registry: AssetFormatRegistry) -> Self {
        self.formats = registry;
        self
    }

    pub fn set_format_registry(&mut self, registry: AssetFormatRegistry) {
        self.formats = registry;
    }

    pub fn format_registry(&self) -> &AssetFormatRegistry {
        &self.formats
    }

    pub fn with_compatibility(mut self, compatibility: CatalogCompatibility) -> Self {
        self.compatibility = compatibility;
        self
    }

    pub fn set_compatibility(&mut self, compatibility: CatalogCompatibility) {
        self.compatibility = compatibility;
    }

    pub fn compatibility(&self) -> &CatalogCompatibility {
        &self.compatibility
    }

    fn validate_catalog(&self, catalog: &AssetCatalog) -> Result<(), AssetError> {
        catalog
            .compatibility()
            .validate_against(&self.compatibility)?;
        if !self.kinds.is_empty() {
            self.kinds.validate_catalog(catalog)?;
        }
        if !self.formats.is_empty() {
            self.formats.validate_catalog(catalog)?;
        }
        Ok(())
    }

    /// Mount a read-only content volume with its catalog layer.
    ///
    /// Higher `priority` wins during resolution; equal priority for the same
    /// asset is reported as a conflict instead of relying on mount order.
    /// Incompatible catalogs or records with unknown kinds / unsupported
    /// format versions are rejected before mounting.
    pub fn mount(
        &mut self,
        volume: Arc<dyn ContentVolume>,
        catalog: Arc<AssetCatalog>,
        priority: i32,
    ) -> Result<MountId, AssetError> {
        self.validate_catalog(&catalog)?;
        self.next_mount_id = self.next_mount_id.saturating_add(1);
        let id = MountId(self.next_mount_id);
        self.mounts.insert(
            id,
            Mount {
                volume,
                catalog,
                priority,
            },
        );
        Ok(id)
    }

    pub fn unmount(&mut self, mount_id: MountId) -> bool {
        self.revisions.remove(&mount_id);
        self.mounts.remove(&mount_id).is_some()
    }

    pub fn mount_count(&self) -> usize {
        self.mounts.len()
    }

    fn swap_catalog(
        &mut self,
        mount_id: MountId,
        catalog: Arc<AssetCatalog>,
    ) -> Result<Option<CatalogSwap>, AssetError> {
        let Some(mount) = self.mounts.get(&mount_id) else {
            return Ok(None);
        };
        let current_generation = mount.catalog.generation();
        self.validate_catalog(&catalog)?;
        if catalog.generation() <= current_generation {
            return Err(AssetError::CatalogGenerationNotMonotonic {
                current: current_generation,
                proposed: catalog.generation(),
            });
        }
        let mount = self
            .mounts
            .get_mut(&mount_id)
            .expect("mount presence checked above");
        let previous = std::mem::replace(&mut mount.catalog, catalog);
        let current = Arc::clone(&mount.catalog);
        Ok(Some(CatalogSwap { previous, current }))
    }

    fn commit_revision(
        &mut self,
        mount_id: MountId,
        previous: &AssetCatalog,
        current: &AssetCatalog,
    ) -> CatalogRevision {
        let revision = CatalogRevision {
            mount_id,
            previous_generation: previous.generation(),
            new_generation: current.generation(),
            changes: previous.diff(current),
        };
        self.revisions.insert(mount_id, revision.clone());
        revision
    }

    /// Replace the catalog generation of an existing mount.
    ///
    /// New resolutions/loads use the new catalog; requests and scopes already
    /// created keep their captured record and generation. The replacement must
    /// be compatible and carry a strictly greater generation. The resulting
    /// revision is available through [`Self::latest_revision`].
    pub fn replace_catalog(
        &mut self,
        mount_id: MountId,
        catalog: Arc<AssetCatalog>,
    ) -> Result<Option<Arc<AssetCatalog>>, AssetError> {
        let Some(swap) = self.swap_catalog(mount_id, catalog)? else {
            return Ok(None);
        };
        self.commit_revision(mount_id, &swap.previous, &swap.current);
        Ok(Some(swap.previous))
    }

    /// Replace the catalog generation and return the recorded revision with
    /// added, updated and removed asset ids.
    pub fn replace_catalog_with_revision(
        &mut self,
        mount_id: MountId,
        catalog: Arc<AssetCatalog>,
    ) -> Result<Option<CatalogRevision>, AssetError> {
        let Some(swap) = self.swap_catalog(mount_id, catalog)? else {
            return Ok(None);
        };
        Ok(Some(self.commit_revision(
            mount_id,
            &swap.previous,
            &swap.current,
        )))
    }

    pub fn catalog_generation(&self, mount_id: MountId) -> Option<u64> {
        self.mounts
            .get(&mount_id)
            .map(|mount| mount.catalog.generation())
    }

    /// Latest recorded catalog revision for `mount_id`, if it was replaced.
    pub fn latest_revision(&self, mount_id: MountId) -> Option<&CatalogRevision> {
        self.revisions.get(&mount_id)
    }

    /// Replace a mount's catalog and prune cached entries from superseded generations.
    pub fn replace_catalog_pruning_cache(
        &mut self,
        mount_id: MountId,
        catalog: Arc<AssetCatalog>,
        cache: &AssetCache,
    ) -> Result<Option<Arc<AssetCatalog>>, AssetError> {
        let Some(swap) = self.swap_catalog(mount_id, catalog)? else {
            return Ok(None);
        };
        self.commit_revision(mount_id, &swap.previous, &swap.current);
        cache.invalidate_other_generations(mount_id, swap.current.generation());
        Ok(Some(swap.previous))
    }

    /// Replace a mount's catalog, return the revision and prune superseded cache generations.
    pub fn replace_catalog_with_revision_pruning_cache(
        &mut self,
        mount_id: MountId,
        catalog: Arc<AssetCatalog>,
        cache: &AssetCache,
    ) -> Result<Option<CatalogRevision>, AssetError> {
        let Some(swap) = self.swap_catalog(mount_id, catalog)? else {
            return Ok(None);
        };
        let revision = self.commit_revision(mount_id, &swap.previous, &swap.current);
        cache.invalidate_other_generations(mount_id, revision.new_generation);
        Ok(Some(revision))
    }

    /// Resolve an asset record across mounted catalog layers.
    pub fn resolve_record(&self, asset_id: AssetId) -> Result<Option<ResolvedRecord>, AssetError> {
        let mut best: Option<(i32, MountId, &Mount)> = None;
        let mut conflict_priority: Option<i32> = None;
        for (mount_id, mount) in &self.mounts {
            if mount.catalog.get(asset_id).is_none() {
                continue;
            }
            match best {
                None => best = Some((mount.priority, *mount_id, mount)),
                Some((priority, _, _)) if mount.priority > priority => {
                    best = Some((mount.priority, *mount_id, mount));
                    conflict_priority = None;
                }
                Some((priority, _, _)) if mount.priority == priority => {
                    conflict_priority = Some(priority);
                }
                Some(_) => {}
            }
        }
        if let Some(priority) = conflict_priority {
            return Err(AssetError::CatalogConflict { asset_id, priority });
        }
        let Some((_, mount_id, mount)) = best else {
            return Ok(None);
        };
        let record = mount
            .catalog
            .get(asset_id)
            .expect("resolved mount contains record")
            .clone();
        if !self.kinds.is_empty() {
            self.kinds.validate_record(&record)?;
        }
        if !self.formats.is_empty() {
            self.formats.validate_record(&record)?;
        }
        Ok(Some(ResolvedRecord {
            record,
            mount_id,
            catalog_generation: mount.catalog.generation(),
        }))
    }

    /// Synchronously read and verify all chunks of `asset_id`.
    ///
    /// This explicit blocking API is useful for tools/tests; engine frame code
    /// should use [`Self::load_asset_async`] on the IO task runtime.
    pub fn load_asset(&self, asset_id: AssetId) -> Result<LoadedAsset, AssetError> {
        let resolved = self
            .resolve_record(asset_id)?
            .ok_or_else(|| AssetError::NotFound(format!("asset {}", asset_id.0)))?;
        let mount = self
            .mounts
            .get(&resolved.mount_id)
            .expect("resolved mount exists");
        let bytes = read_asset_chunks(&mount.volume, &resolved.record, None)?;
        Ok(LoadedAsset {
            record: resolved.record,
            bytes,
            mount_id: resolved.mount_id,
            catalog_generation: resolved.catalog_generation,
        })
    }

    /// Decode a previously loaded asset through this store's kind registry and container policy.
    pub fn decode_loaded_asset(&self, loaded: &LoadedAsset) -> Result<DecodedAsset, AssetError> {
        loaded.decode(&self.kinds, &self.formats)
    }

    /// Synchronously load and decode an asset through the mounted catalog and kind registry.
    pub fn load_decoded_asset(&self, asset_id: AssetId) -> Result<DecodedAsset, AssetError> {
        let loaded = self.load_asset(asset_id)?;
        self.decode_loaded_asset(&loaded)
    }

    /// Synchronously load an asset through a bounded shared cache.
    ///
    /// Cache hits return the existing allocation without touching the content
    /// volume. Misses resolve against the current catalog generation and store
    /// the verified result under that generation's key.
    pub fn load_asset_cached(
        &self,
        cache: &AssetCache,
        asset_id: AssetId,
    ) -> Result<Arc<LoadedAsset>, AssetError> {
        let resolved = self
            .resolve_record(asset_id)?
            .ok_or_else(|| AssetError::NotFound(format!("asset {}", asset_id.0)))?;
        let key = AssetCacheKey::new(resolved.mount_id, resolved.catalog_generation, asset_id);
        if let Some(loaded) = cache.get(&key) {
            return Ok(loaded);
        }
        let bytes = {
            let mount = self
                .mounts
                .get(&resolved.mount_id)
                .expect("resolved mount exists");
            read_asset_chunks(&mount.volume, &resolved.record, None)?
        };
        let loaded = Arc::new(LoadedAsset {
            record: resolved.record,
            bytes,
            mount_id: resolved.mount_id,
            catalog_generation: resolved.catalog_generation,
        });
        cache.insert(key, Arc::clone(&loaded));
        Ok(loaded)
    }

    /// Spawn an asynchronous chunk read/verification load on the task runtime.
    ///
    /// The store snapshot (mount, record, volume handle) is captured at request
    /// creation; later unmounts or catalog replacements do not change the
    /// in-flight request.
    pub fn load_asset_async(
        &self,
        tasks: &TaskRuntime,
        asset_id: AssetId,
    ) -> Result<AssetLoadRequest, AssetError> {
        let resolved = self
            .resolve_record(asset_id)?
            .ok_or_else(|| AssetError::NotFound(format!("asset {}", asset_id.0)))?;
        let key = LoadKey {
            mount_id: resolved.mount_id,
            catalog_generation: resolved.catalog_generation,
            asset_id,
        };
        let mut in_flight = self.in_flight.lock();
        in_flight.retain(|_, shared| !shared_is_done(shared));
        if let Some(existing) = in_flight.get(&key) {
            if !shared_is_done(existing) {
                return Ok(AssetLoadRequest::from_shared(Arc::clone(existing)));
            }
            in_flight.remove(&key);
        }
        let volume = Arc::clone(
            &self
                .mounts
                .get(&resolved.mount_id)
                .expect("resolved mount exists")
                .volume,
        );
        let shared = new_load_shared();
        let worker_shared = Arc::clone(&shared);
        tasks.spawn(Priority::Normal, None, "asset.load", move |_context| {
            let result =
                read_asset_chunks(&volume, &resolved.record, Some(&worker_shared.cancelled)).map(
                    |bytes| LoadedAsset {
                        record: resolved.record,
                        bytes,
                        mount_id: resolved.mount_id,
                        catalog_generation: resolved.catalog_generation,
                    },
                );
            finish_load(&worker_shared, result);
        });
        let request = AssetLoadRequest::from_shared(Arc::clone(&shared));
        in_flight.insert(key, shared);
        Ok(request)
    }

    /// Resolve roots plus their transitive `Strong` dependency closure.
    ///
    /// `Optional` and `Weak` dependencies are not auto-loaded. Cycles in the
    /// strong closure are rejected, and a missing strong dependency reports
    /// both parent and dependency.
    pub fn resolve_closure(&self, roots: &[AssetId]) -> Result<Vec<AssetId>, AssetError> {
        let mut visiting = BTreeSet::new();
        let mut visited = BTreeSet::new();
        for &root in roots {
            if self.resolve_record(root)?.is_none() {
                return Err(AssetError::NotFound(format!("asset {}", root.0)));
            }
            self.visit_dependency(root, &mut visiting, &mut visited)?;
        }
        Ok(visited.into_iter().collect())
    }

    fn visit_dependency(
        &self,
        asset_id: AssetId,
        visiting: &mut BTreeSet<AssetId>,
        visited: &mut BTreeSet<AssetId>,
    ) -> Result<(), AssetError> {
        if visited.contains(&asset_id) {
            return Ok(());
        }
        if !visiting.insert(asset_id) {
            return Err(AssetError::DependencyCycle(asset_id));
        }
        let resolved = self
            .resolve_record(asset_id)?
            .expect("dependency record resolved before visiting");
        for dependency in &resolved.record.dependencies {
            if dependency.kind != AssetDependencyKind::Strong {
                continue;
            }
            if self.resolve_record(dependency.asset_id)?.is_none() {
                return Err(AssetError::MissingDependency {
                    parent: asset_id,
                    dependency: dependency.asset_id,
                });
            }
            self.visit_dependency(dependency.asset_id, visiting, visited)?;
        }
        visiting.remove(&asset_id);
        visited.insert(asset_id);
        Ok(())
    }

    /// Create an asynchronous load scope for `roots` and their strong closure.
    pub fn create_scope(
        &mut self,
        tasks: &TaskRuntime,
        roots: &[AssetId],
    ) -> Result<AssetScope, AssetError> {
        let assets = self.resolve_closure(roots)?;
        let mut requests = BTreeMap::new();
        for &asset_id in &assets {
            match self.load_asset_async(tasks, asset_id) {
                Ok(request) => {
                    requests.insert(asset_id, request);
                }
                Err(error) => {
                    drop(requests);
                    return Err(error);
                }
            }
        }
        self.next_scope_id = self.next_scope_id.saturating_add(1);
        let scope_id = AssetScopeId(self.next_scope_id);
        for &asset_id in &assets {
            let count = self.scope_references.entry(asset_id).or_insert(0);
            *count = count.saturating_add(1);
        }
        self.scopes.insert(scope_id, assets.clone());
        Ok(AssetScope::new(scope_id, roots.to_vec(), assets, requests))
    }

    /// Release scope ownership; cancels an in-flight scope and drops its refs.
    pub fn release_scope(&mut self, scope: &AssetScope) -> bool {
        let scope_id = scope.id();
        let Some(assets) = self.scopes.remove(&scope_id) else {
            return false;
        };
        scope.release();
        for asset_id in assets {
            if let Some(count) = self.scope_references.get_mut(&asset_id) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.scope_references.remove(&asset_id);
                }
            }
        }
        true
    }

    pub fn scope_count(&self) -> usize {
        self.scopes.len()
    }

    /// Take an explicit pin on an asset that currently resolves in a catalog.
    pub fn pin_asset(&mut self, asset_id: AssetId) -> Result<u32, AssetError> {
        if self.resolve_record(asset_id)?.is_none() {
            return Err(AssetError::NotFound(format!("asset {}", asset_id.0)));
        }
        let count = self.pins.entry(asset_id).or_insert(0);
        *count = count.saturating_add(1);
        Ok(*count)
    }

    pub fn unpin_asset(&mut self, asset_id: AssetId) -> u32 {
        let Some(count) = self.pins.get_mut(&asset_id) else {
            return 0;
        };
        *count = count.saturating_sub(1);
        let remaining = *count;
        if remaining == 0 {
            self.pins.remove(&asset_id);
        }
        remaining
    }

    pub fn pin_count(&self, asset_id: AssetId) -> u32 {
        self.pins.get(&asset_id).copied().unwrap_or(0)
    }

    pub fn scope_ref_count(&self, asset_id: AssetId) -> u32 {
        self.scope_references.get(&asset_id).copied().unwrap_or(0)
    }

    pub fn is_referenced(&self, asset_id: AssetId) -> bool {
        self.pin_count(asset_id) > 0 || self.scope_ref_count(asset_id) > 0
    }

    /// Allocate a non-owning runtime handle for an asset present in a catalog.
    pub fn allocate_handle(&mut self, asset_id: AssetId) -> Result<AssetHandle, AssetError> {
        if self.resolve_record(asset_id)?.is_none() {
            return Err(AssetError::NotFound(format!("asset {}", asset_id.0)));
        }
        Ok(self.handles.insert(asset_id))
    }

    pub fn resolve_handle(&self, handle: AssetHandle) -> Option<AssetId> {
        self.handles.resolve(handle)
    }

    pub fn release_handle(&mut self, handle: AssetHandle) -> Option<AssetId> {
        self.handles.remove(handle)
    }

    pub fn handle_count(&self) -> usize {
        self.handles.len()
    }
}
