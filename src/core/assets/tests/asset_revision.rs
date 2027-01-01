use std::sync::Arc;

use resonate_assets::{
    AssetCache, AssetCacheKey, AssetCatalog, AssetCatalogDiff, AssetChangeKind, AssetError,
    AssetFormatRegistry, AssetId, AssetKindRegistry, AssetRecord, AssetService, CatalogFile,
    ChunkStore, ContentHash, ContentStore, ContentVolume, MemoryVolume, MountId,
};

fn record(id: u64, kind: &str, bytes: &[u8]) -> (AssetRecord, ContentHash) {
    let hash = ContentHash::hash(bytes);
    (
        AssetRecord {
            id: AssetId(id),
            kind: kind.to_string(),
            format: kind.to_string(),
            format_version: 1,
            chunks: vec![hash],
            size_hint: bytes.len() as u64,
            dependencies: Vec::new(),
        },
        hash,
    )
}

fn volume_with(entries: &[(&[u8], ContentHash)]) -> MemoryVolume {
    let mut volume = MemoryVolume::new();
    for (bytes, hash) in entries {
        volume
            .insert(ChunkStore::locator_for(hash), bytes.to_vec())
            .unwrap();
    }
    volume
}

#[test]
fn catalog_diff_reports_added_updated_and_removed_assets() {
    let (a, _) = record(1, "test.kind", b"alpha");
    let (b, _) = record(2, "test.kind", b"beta");
    let (c, _) = record(3, "test.kind", b"gamma");
    let (b_updated, _) = record(2, "test.kind", b"beta-v2");
    let (d, _) = record(4, "test.kind", b"delta");

    let mut first = AssetCatalog::new(1);
    first.insert(a.clone());
    first.insert(b);
    first.insert(c);
    let mut second = AssetCatalog::new(2);
    second.insert(a);
    second.insert(b_updated);
    second.insert(d);

    let diff = first.diff(&second);
    assert_eq!(diff.added, vec![AssetId(4)]);
    assert_eq!(diff.updated, vec![AssetId(2)]);
    assert_eq!(diff.removed, vec![AssetId(3)]);
    assert_eq!(diff.len(), 3);
    assert!(!diff.is_empty());
    assert_eq!(diff.change_for(AssetId(1)), None);
    assert_eq!(diff.change_for(AssetId(2)), Some(AssetChangeKind::Updated));
    assert_eq!(diff.change_for(AssetId(3)), Some(AssetChangeKind::Removed));
    assert_eq!(diff.change_for(AssetId(4)), Some(AssetChangeKind::Added));
    assert_eq!(second.diff(&second), AssetCatalogDiff::default());
    assert!(second.diff(&second).is_empty());
}

#[test]
fn replace_catalog_with_revision_tracks_changes_and_keeps_old_generation() {
    let (a1, a1_hash) = record(1, "test.kind", b"alpha");
    let (b1, b1_hash) = record(2, "test.kind", b"beta");
    let (c1, c1_hash) = record(3, "test.kind", b"gamma");
    let (b2, b2_hash) = record(2, "test.kind", b"beta-v2");
    let (d2, d2_hash) = record(4, "test.kind", b"delta");
    let volume: Arc<dyn ContentVolume> = Arc::new(volume_with(&[
        (b"alpha", a1_hash),
        (b"beta", b1_hash),
        (b"gamma", c1_hash),
        (b"beta-v2", b2_hash),
        (b"delta", d2_hash),
    ]));
    let mut first = AssetCatalog::new(1);
    first.insert(a1.clone());
    first.insert(b1);
    first.insert(c1);
    let mut second = AssetCatalog::new(2);
    second.insert(a1.clone());
    second.insert(b2.clone());
    second.insert(d2.clone());

    let mut store = ContentStore::new();
    let mount = store.mount(volume, Arc::new(first), 0).unwrap();
    assert!(store.latest_revision(mount).is_none());
    let old_loaded = store.load_asset(AssetId(2)).unwrap();
    assert_eq!(old_loaded.bytes, b"beta");
    assert_eq!(old_loaded.catalog_generation, 1);

    let revision = store
        .replace_catalog_with_revision(mount, Arc::new(second))
        .unwrap()
        .unwrap();
    assert_eq!(revision.mount_id, mount);
    assert_eq!(revision.previous_generation, 1);
    assert_eq!(revision.new_generation, 2);
    assert!(!revision.is_empty());
    assert_eq!(
        revision.change_for(AssetId(2)),
        Some(AssetChangeKind::Updated)
    );
    assert_eq!(
        revision.change_for(AssetId(3)),
        Some(AssetChangeKind::Removed)
    );
    assert_eq!(
        revision.change_for(AssetId(4)),
        Some(AssetChangeKind::Added)
    );
    assert_eq!(revision.change_for(AssetId(1)), None);
    assert_eq!(store.latest_revision(mount), Some(&revision));

    // Previously captured loads keep old generation bytes.
    assert_eq!(old_loaded.catalog_generation, 1);
    assert_eq!(old_loaded.bytes, b"beta");
    // New resolutions observe the new catalog generation.
    let resolved = store.resolve_record(AssetId(2)).unwrap().unwrap();
    assert_eq!(resolved.catalog_generation, 2);
    let fresh = store.load_asset(AssetId(2)).unwrap();
    assert_eq!(fresh.bytes, b"beta-v2");
    assert_eq!(fresh.catalog_generation, 2);
    assert!(matches!(
        store.load_asset(AssetId(3)),
        Err(AssetError::NotFound(_))
    ));
    assert_eq!(store.load_asset(AssetId(4)).unwrap().bytes, b"delta");

    // Generation must be strictly increasing; failed replacements record nothing.
    let error = store
        .replace_catalog_with_revision(mount, Arc::new(AssetCatalog::new(2)))
        .unwrap_err();
    assert_eq!(
        error,
        AssetError::CatalogGenerationNotMonotonic {
            current: 2,
            proposed: 2,
        }
    );
    assert_eq!(store.latest_revision(mount), Some(&revision));
    assert!(
        store
            .replace_catalog_with_revision(MountId(99), Arc::new(AssetCatalog::new(3)))
            .unwrap()
            .is_none()
    );

    // Replacing with an identical catalog still records an empty revision.
    let mut third = AssetCatalog::new(3);
    third.insert(a1);
    third.insert(b2);
    third.insert(d2);
    let empty_revision = store
        .replace_catalog_with_revision(mount, Arc::new(third))
        .unwrap()
        .unwrap();
    assert_eq!(empty_revision.previous_generation, 2);
    assert_eq!(empty_revision.new_generation, 3);
    assert!(empty_revision.is_empty());
    assert_eq!(empty_revision.change_for(AssetId(2)), None);
    assert_eq!(store.catalog_generation(mount), Some(3));

    assert!(store.unmount(mount));
    assert!(store.latest_revision(mount).is_none());
}

#[test]
fn asset_service_replace_catalog_tracks_revision_and_prunes_cache() {
    let (b1, b1_hash) = record(2, "test.kind", b"beta");
    let (b2, b2_hash) = record(2, "test.kind", b"beta-v2");
    let volume: Arc<dyn ContentVolume> =
        Arc::new(volume_with(&[(b"beta", b1_hash), (b"beta-v2", b2_hash)]));
    let mut first = AssetCatalog::new(1);
    first.insert(b1);
    let mut second = AssetCatalog::new(2);
    second.insert(b2);
    let mut service = AssetService::new(AssetKindRegistry::new(), AssetFormatRegistry::new());
    let mount = service.mount(volume, first, 0).unwrap();
    let cache = AssetCache::new(1024);
    let old_key = AssetCacheKey::new(mount, 1, AssetId(2));
    let old_cached = service.load_raw_cached(&cache, AssetId(2)).unwrap();
    assert_eq!(old_cached.bytes, b"beta");
    assert_eq!(old_cached.catalog_generation, 1);
    assert!(cache.contains(&old_key));
    // Simulate a consumer still holding the old revision.
    let retained = Arc::clone(&old_cached);
    drop(old_cached);

    let revision = service
        .replace_catalog_pruning_cache(mount, second, &cache)
        .unwrap()
        .unwrap();
    assert_eq!(revision.previous_generation, 1);
    assert_eq!(revision.new_generation, 2);
    assert_eq!(
        revision.change_for(AssetId(2)),
        Some(AssetChangeKind::Updated)
    );
    assert_eq!(service.latest_revision(mount), Some(&revision));
    assert!(!cache.contains(&old_key));
    assert_eq!(retained.catalog_generation, 1);
    assert_eq!(retained.bytes, b"beta");

    let fresh = service.load_raw_cached(&cache, AssetId(2)).unwrap();
    assert_eq!(fresh.bytes, b"beta-v2");
    assert_eq!(fresh.catalog_generation, 2);
    assert!(cache.contains(&AssetCacheKey::new(mount, 2, AssetId(2))));

    // File-based catalog replacement reads the next generation from disk.
    let mut third = AssetCatalog::new(3);
    third.insert(record(2, "test.kind", b"beta-v2").0);
    let catalog_file = CatalogFile::from_catalog(&third);
    let path = std::env::temp_dir().join(format!(
        "resonate-asset-revision-{}.rscat",
        std::process::id()
    ));
    catalog_file.write_to_path(&path).unwrap();
    let file_revision = service
        .replace_catalog_from_path(mount, &path)
        .unwrap()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(file_revision.previous_generation, 2);
    assert_eq!(file_revision.new_generation, 3);
    assert!(file_revision.is_empty());
    assert_eq!(service.latest_revision(mount), Some(&file_revision));
}
