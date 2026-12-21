//! Bounded LRU cache for verified loaded assets.

use parking_lot::{Mutex, MutexGuard};
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::{AssetId, LoadedAsset, MountId};

/// Cache key capturing the mount and catalog generation that produced a load.
///
/// A catalog replacement changes the generation, so old-generation bytes stay
/// addressable only under the old key and are never returned for a new
/// resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetCacheKey {
    pub mount_id: MountId,
    pub catalog_generation: u64,
    pub asset_id: AssetId,
}

impl AssetCacheKey {
    pub const fn new(mount_id: MountId, catalog_generation: u64, asset_id: AssetId) -> Self {
        Self {
            mount_id,
            catalog_generation,
            asset_id,
        }
    }

    pub fn for_loaded(asset: &LoadedAsset) -> Self {
        Self {
            mount_id: asset.mount_id,
            catalog_generation: asset.catalog_generation,
            asset_id: asset.record.id,
        }
    }
}

struct CacheEntry {
    loaded: Arc<LoadedAsset>,
    bytes: usize,
    last_used: u64,
    pinned: bool,
}

struct CacheState {
    entries: BTreeMap<AssetCacheKey, CacheEntry>,
    tick: u64,
    used_bytes: usize,
    pinned_bytes: usize,
}

/// Result of inserting an entry into [`AssetCache`].
#[derive(Debug, Clone, Default)]
pub struct CacheInsert {
    /// Whether the entry is resident in the cache after the insertion.
    pub cached: bool,
    /// Entries evicted to satisfy the byte budget, in eviction order.
    pub evicted: Vec<Arc<LoadedAsset>>,
}

/// Thread-safe bounded LRU cache for loaded asset bytes.
///
/// Entries are keyed by mount, catalog generation, and asset id. Pinned
/// entries are never evicted implicitly; pinning an entry can leave
/// `used_bytes()` above `budget_bytes()` until entries are unpinned and
/// [`Self::trim`] is called.
pub struct AssetCache {
    budget_bytes: usize,
    state: Mutex<CacheState>,
}

impl std::fmt::Debug for AssetCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.lock_state();
        f.debug_struct("AssetCache")
            .field("budget_bytes", &self.budget_bytes)
            .field("used_bytes", &state.used_bytes)
            .field("pinned_bytes", &state.pinned_bytes)
            .field("entries", &state.entries.len())
            .finish()
    }
}

impl AssetCache {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            budget_bytes,
            state: Mutex::new(CacheState {
                entries: BTreeMap::new(),
                tick: 0,
                used_bytes: 0,
                pinned_bytes: 0,
            }),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, CacheState> {
        self.state.lock()
    }

    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    pub fn used_bytes(&self) -> usize {
        self.lock_state().used_bytes
    }

    pub fn pinned_bytes(&self) -> usize {
        self.lock_state().pinned_bytes
    }

    pub fn len(&self) -> usize {
        self.lock_state().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn keys(&self) -> Vec<AssetCacheKey> {
        self.lock_state().entries.keys().copied().collect()
    }

    pub fn contains(&self, key: &AssetCacheKey) -> bool {
        self.lock_state().entries.contains_key(key)
    }

    pub fn is_pinned(&self, key: &AssetCacheKey) -> bool {
        self.lock_state()
            .entries
            .get(key)
            .is_some_and(|entry| entry.pinned)
    }

    /// Look up an entry without changing its LRU recency.
    pub fn peek(&self, key: &AssetCacheKey) -> Option<Arc<LoadedAsset>> {
        self.lock_state()
            .entries
            .get(key)
            .map(|entry| Arc::clone(&entry.loaded))
    }

    /// Look up an entry and mark it as most recently used.
    pub fn get(&self, key: &AssetCacheKey) -> Option<Arc<LoadedAsset>> {
        let mut state = self.lock_state();
        let tick = state.tick.saturating_add(1);
        let loaded = {
            let entry = state.entries.get_mut(key)?;
            entry.last_used = tick;
            Arc::clone(&entry.loaded)
        };
        state.tick = tick;
        Some(loaded)
    }

    /// Insert a loaded asset, evicting unpinned LRU entries to stay in budget.
    pub fn insert(&self, key: AssetCacheKey, loaded: Arc<LoadedAsset>) -> CacheInsert {
        let entry_bytes = loaded.bytes.len();
        let mut state = self.lock_state();
        if entry_bytes > self.budget_bytes {
            return CacheInsert::default();
        }
        let existing_pinned = state.entries.get(&key).is_some_and(|entry| entry.pinned);
        let available_for_unpinned = self.budget_bytes.saturating_sub(state.pinned_bytes);
        if !existing_pinned && entry_bytes > available_for_unpinned {
            return CacheInsert::default();
        }
        if let Some(previous) = state.entries.remove(&key) {
            state.used_bytes = state.used_bytes.saturating_sub(previous.bytes);
            if previous.pinned {
                state.pinned_bytes = state.pinned_bytes.saturating_sub(previous.bytes);
            }
        }
        let mut evicted = Vec::new();
        while state.used_bytes.saturating_add(entry_bytes) > self.budget_bytes {
            let Some(victim) = state
                .entries
                .iter()
                .filter(|(_, entry)| !entry.pinned)
                .min_by_key(|(key, entry)| (entry.last_used, **key))
                .map(|(key, _)| *key)
            else {
                break;
            };
            if let Some(entry) = state.entries.remove(&victim) {
                state.used_bytes = state.used_bytes.saturating_sub(entry.bytes);
                evicted.push(entry.loaded);
            }
        }
        let tick = state.tick.saturating_add(1);
        state.tick = tick;
        state.used_bytes = state.used_bytes.saturating_add(entry_bytes);
        if existing_pinned {
            state.pinned_bytes = state.pinned_bytes.saturating_add(entry_bytes);
        }
        state.entries.insert(
            key,
            CacheEntry {
                loaded,
                bytes: entry_bytes,
                last_used: tick,
                pinned: existing_pinned,
            },
        );
        CacheInsert {
            cached: true,
            evicted,
        }
    }

    /// Remove one entry explicitly, including pinned entries.
    pub fn remove(&self, key: &AssetCacheKey) -> Option<Arc<LoadedAsset>> {
        let mut state = self.lock_state();
        let entry = state.entries.remove(key)?;
        state.used_bytes = state.used_bytes.saturating_sub(entry.bytes);
        if entry.pinned {
            state.pinned_bytes = state.pinned_bytes.saturating_sub(entry.bytes);
        }
        Some(entry.loaded)
    }

    /// Pin a resident entry so implicit eviction skips it.
    pub fn pin(&self, key: &AssetCacheKey) -> bool {
        let mut state = self.lock_state();
        let Some(entry) = state.entries.get_mut(key) else {
            return false;
        };
        if !entry.pinned {
            entry.pinned = true;
            let bytes = entry.bytes;
            state.pinned_bytes = state.pinned_bytes.saturating_add(bytes);
        }
        true
    }

    /// Clear the pinned flag of a resident entry.
    pub fn unpin(&self, key: &AssetCacheKey) -> bool {
        let mut state = self.lock_state();
        let Some(entry) = state.entries.get_mut(key) else {
            return false;
        };
        if entry.pinned {
            entry.pinned = false;
            let bytes = entry.bytes;
            state.pinned_bytes = state.pinned_bytes.saturating_sub(bytes);
        }
        true
    }

    /// Evict unpinned entries until the byte budget is satisfied.
    pub fn trim(&self) -> Vec<Arc<LoadedAsset>> {
        let mut state = self.lock_state();
        evict_until_budget(&mut state, self.budget_bytes)
    }

    /// Remove all entries for a mount and return them.
    pub fn invalidate_mount(&self, mount_id: MountId) -> Vec<Arc<LoadedAsset>> {
        self.remove_matching(|key| key.mount_id == mount_id)
    }

    /// Remove all entries for one mount and catalog generation.
    pub fn invalidate_generation(
        &self,
        mount_id: MountId,
        catalog_generation: u64,
    ) -> Vec<Arc<LoadedAsset>> {
        self.remove_matching(|key| {
            key.mount_id == mount_id && key.catalog_generation == catalog_generation
        })
    }

    /// Remove entries for a mount whose catalog generation is not current.
    pub fn invalidate_other_generations(
        &self,
        mount_id: MountId,
        current_generation: u64,
    ) -> Vec<Arc<LoadedAsset>> {
        self.remove_matching(|key| {
            key.mount_id == mount_id && key.catalog_generation != current_generation
        })
    }

    /// Remove all entries for one asset id across mounts and generations.
    pub fn invalidate_asset(&self, asset_id: AssetId) -> Vec<Arc<LoadedAsset>> {
        self.remove_matching(|key| key.asset_id == asset_id)
    }

    /// Remove every entry and return them.
    pub fn clear(&self) -> Vec<Arc<LoadedAsset>> {
        self.remove_matching(|_| true)
    }

    fn remove_matching(&self, predicate: impl Fn(&AssetCacheKey) -> bool) -> Vec<Arc<LoadedAsset>> {
        let mut state = self.lock_state();
        let keys: Vec<AssetCacheKey> = state
            .entries
            .keys()
            .filter(|key| predicate(key))
            .copied()
            .collect();
        let mut removed = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(entry) = state.entries.remove(&key) {
                state.used_bytes = state.used_bytes.saturating_sub(entry.bytes);
                if entry.pinned {
                    state.pinned_bytes = state.pinned_bytes.saturating_sub(entry.bytes);
                }
                removed.push(entry.loaded);
            }
        }
        removed
    }
}

fn evict_until_budget(state: &mut CacheState, budget_bytes: usize) -> Vec<Arc<LoadedAsset>> {
    let mut evicted = Vec::new();
    while state.used_bytes > budget_bytes {
        let Some(victim) = state
            .entries
            .iter()
            .filter(|(_, entry)| !entry.pinned)
            .min_by_key(|(key, entry)| (entry.last_used, **key))
            .map(|(key, _)| *key)
        else {
            break;
        };
        if let Some(entry) = state.entries.remove(&victim) {
            state.used_bytes = state.used_bytes.saturating_sub(entry.bytes);
            evicted.push(entry.loaded);
        }
    }
    evicted
}
