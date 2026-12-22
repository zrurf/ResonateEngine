use std::sync::Arc;

use resonate_assets::{
    AssetCache, AssetCacheKey, AssetCatalog, AssetId, AssetRecord, ContentHash, ContentStore,
    LoadedAsset, MemoryVolume, MountId,
};

fn loaded(id: u64, mount: u64, bytes: &[u8]) -> Arc<LoadedAsset> {
    loaded_generation(id, mount, 1, bytes)
}

fn loaded_generation(
    id: u64,
    mount: u64,
    catalog_generation: u64,
    bytes: &[u8],
) -> Arc<LoadedAsset> {
    Arc::new(LoadedAsset {
        record: AssetRecord {
            id: AssetId(id),
            kind: "test.asset".to_string(),
            format: "test.asset".to_string(),
            format_version: 1,
            chunks: vec![ContentHash::hash(bytes)],
            size_hint: bytes.len() as u64,
            dependencies: Vec::new(),
        },
        bytes: bytes.to_vec(),
        mount_id: MountId(mount),
        catalog_generation,
    })
}

fn key(id: u64, mount: u64) -> AssetCacheKey {
    AssetCacheKey::new(MountId(mount), 1, AssetId(id))
}

#[test]
fn lru_eviction_uses_least_recently_used_unpinned_entry() {
    let cache = AssetCache::new(11);
    assert!(cache.insert(key(1, 1), loaded(1, 1, b"aaaa")).cached);
    assert!(cache.insert(key(2, 1), loaded(2, 1, b"bbbb")).cached);
    assert_eq!(cache.used_bytes(), 8);
    assert!(cache.get(&key(1, 1)).is_some());
    let inserted = cache.insert(key(3, 1), loaded(3, 1, b"cccc"));
    assert!(inserted.cached);
    assert_eq!(inserted.evicted.len(), 1);
    assert_eq!(inserted.evicted[0].record.id, AssetId(2));
    assert_eq!(cache.used_bytes(), 8);
    assert!(cache.contains(&key(1, 1)));
    assert!(!cache.contains(&key(2, 1)));
    assert!(cache.contains(&key(3, 1)));
    let keys = cache.keys();
    assert_eq!(keys.len(), 2);
    assert_eq!(cache.peek(&key(1, 1)).unwrap().record.id, AssetId(1));
}

#[test]
fn oversized_and_pinned_entries_respect_budget() {
    let cache = AssetCache::new(8);
    assert!(!cache.insert(key(1, 1), loaded(1, 1, b"123456789")).cached);
    assert!(cache.is_empty());

    assert!(cache.insert(key(2, 1), loaded(2, 1, b"abcd")).cached);
    assert!(cache.pin(&key(2, 1)));
    assert_eq!(cache.pinned_bytes(), 4);
    let inserted = cache.insert(key(3, 1), loaded(3, 1, b"efgh"));
    assert!(inserted.cached);
    assert!(cache.contains(&key(2, 1)));
    assert!(cache.contains(&key(3, 1)));
    let inserted = cache.insert(key(4, 1), loaded(4, 1, b"ijkl"));
    assert!(inserted.cached);
    assert_eq!(inserted.evicted.len(), 1);
    assert_eq!(inserted.evicted[0].record.id, AssetId(3));
    assert!(cache.is_pinned(&key(2, 1)));
    assert!(!cache.contains(&key(3, 1)));

    let small = AssetCache::new(4);
    assert!(small.insert(key(1, 1), loaded(1, 1, b"abcd")).cached);
    assert!(small.pin(&key(1, 1)));
    let rejected = small.insert(key(2, 1), loaded(2, 1, b"efgh"));
    assert!(!rejected.cached);
    assert!(rejected.evicted.is_empty());
    assert!(small.contains(&key(1, 1)));
    assert!(!small.contains(&key(2, 1)));
    assert!(small.unpin(&key(1, 1)));
    assert_eq!(small.pinned_bytes(), 0);
}

#[test]
fn invalidation_removes_matching_entries_and_reports_bytes() {
    let cache = AssetCache::new(64);
    cache.insert(key(1, 1), loaded(1, 1, b"aa"));
    cache.insert(key(1, 2), loaded(1, 2, b"bb"));
    cache.insert(key(2, 2), loaded(2, 2, b"cc"));
    assert_eq!(cache.len(), 3);
    assert_eq!(cache.used_bytes(), 6);

    let removed = cache.invalidate_asset(AssetId(1));
    assert_eq!(removed.len(), 2);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.used_bytes(), 2);

    cache.insert(key(3, 3), loaded(3, 3, b"dd"));
    let removed = cache.invalidate_mount(MountId(2));
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].record.id, AssetId(2));
    assert_eq!(cache.len(), 1);

    assert!(cache.remove(&key(3, 3)).is_some());
    assert_eq!(cache.len(), 0);
    assert!(cache.is_empty());
    cache.insert(key(4, 4), loaded(4, 4, b"ee"));
    let cleared = cache.clear();
    assert_eq!(cleared.len(), 1);
    assert!(cache.is_empty());
    assert_eq!(cache.used_bytes(), 0);
}

fn memory_volume(chunks: &[(&[u8], ContentHash)]) -> MemoryVolume {
    let mut volume = MemoryVolume::new();
    for (bytes, hash) in chunks {
        volume
            .insert(
                resonate_assets::ChunkStore::locator_for(hash),
                bytes.to_vec(),
            )
            .unwrap();
    }
    volume
}

#[test]
fn cached_store_loads_reuse_allocation_and_replace_generation() {
    let v1 = b"version-1";
    let v2 = b"version-2";
    let h1 = ContentHash::hash(v1);
    let h2 = ContentHash::hash(v2);
    let record1 = AssetRecord {
        id: AssetId(1),
        kind: "test.asset".to_string(),
        format: "test.asset".to_string(),
        format_version: 1,
        chunks: vec![h1],
        size_hint: v1.len() as u64,
        dependencies: Vec::new(),
    };
    let record2 = AssetRecord {
        chunks: vec![h2],
        ..record1.clone()
    };
    let volume = memory_volume(&[(v1, h1), (v2, h2)]);
    let mut catalog1 = AssetCatalog::new(1);
    catalog1.insert(record1);
    let mut catalog2 = AssetCatalog::new(2);
    catalog2.insert(record2);

    let mut store = ContentStore::new();
    let mount = store
        .mount(Arc::new(volume), Arc::new(catalog1), 0)
        .unwrap();
    let cache = AssetCache::new(64);

    let first = store.load_asset_cached(&cache, AssetId(1)).unwrap();
    let second = store.load_asset_cached(&cache, AssetId(1)).unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(first.bytes, v1);
    assert_eq!(cache.len(), 1);

    store.replace_catalog(mount, Arc::new(catalog2)).unwrap();
    let third = store.load_asset_cached(&cache, AssetId(1)).unwrap();
    assert!(!Arc::ptr_eq(&first, &third));
    assert_eq!(third.bytes, v2);
    assert_eq!(third.catalog_generation, 2);
    assert_eq!(cache.len(), 2);

    let removed = cache.invalidate_mount(mount);
    assert_eq!(removed.len(), 2);
    assert!(cache.is_empty());
}

#[test]
fn generation_invalidation_prunes_exact_and_superseded_entries() {
    let cache = AssetCache::new(64);
    let key_g = |id, mount, generation| AssetCacheKey::new(MountId(mount), generation, AssetId(id));
    cache.insert(key_g(1, 1, 1), loaded_generation(1, 1, 1, b"old"));
    cache.insert(key_g(1, 1, 2), loaded_generation(1, 1, 2, b"new"));
    cache.insert(key_g(2, 1, 3), loaded_generation(2, 1, 3, b"newer"));
    cache.insert(key_g(1, 2, 1), loaded_generation(1, 2, 1, b"other-mount"));
    assert!(cache.pin(&key_g(2, 1, 3)));

    let removed = cache.invalidate_generation(MountId(1), 1);
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].record.id, AssetId(1));
    assert!(cache.contains(&key_g(1, 1, 2)));
    assert!(cache.contains(&key_g(2, 1, 3)));
    assert!(cache.contains(&key_g(1, 2, 1)));

    let removed = cache.invalidate_other_generations(MountId(1), 2);
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].record.id, AssetId(2));
    assert!(!cache.contains(&key_g(2, 1, 3)));
    assert_eq!(cache.pinned_bytes(), 0);
    assert!(cache.contains(&key_g(1, 1, 2)));
    assert!(cache.contains(&key_g(1, 2, 1)));
    assert_eq!(cache.used_bytes(), 3 + 11);
}

#[test]
fn content_store_catalog_replacement_can_prune_old_cache_generations() {
    let v1 = b"version-1";
    let v2 = b"version-2";
    let h1 = ContentHash::hash(v1);
    let h2 = ContentHash::hash(v2);
    let record1 = AssetRecord {
        id: AssetId(1),
        kind: "test.asset".to_string(),
        format: "test.asset".to_string(),
        format_version: 1,
        chunks: vec![h1],
        size_hint: v1.len() as u64,
        dependencies: Vec::new(),
    };
    let record2 = AssetRecord {
        chunks: vec![h2],
        ..record1.clone()
    };
    let volume = memory_volume(&[(v1, h1), (v2, h2)]);
    let mut catalog1 = AssetCatalog::new(1);
    catalog1.insert(record1);
    let mut catalog2 = AssetCatalog::new(2);
    catalog2.insert(record2);
    let mut store = ContentStore::new();
    let mount = store
        .mount(Arc::new(volume), Arc::new(catalog1), 0)
        .unwrap();
    let cache = AssetCache::new(64);
    let first = store.load_asset_cached(&cache, AssetId(1)).unwrap();
    assert_eq!(first.catalog_generation, 1);

    let previous = store
        .replace_catalog_pruning_cache(mount, Arc::new(catalog2), &cache)
        .unwrap()
        .unwrap();
    assert_eq!(previous.generation(), 1);
    assert!(cache.is_empty());

    let second = store.load_asset_cached(&cache, AssetId(1)).unwrap();
    assert_eq!(second.catalog_generation, 2);
    assert_eq!(cache.len(), 1);
    assert!(cache.contains(&AssetCacheKey::for_loaded(&second)));
}
