use std::sync::Arc;

use resonate_assets::{
    AssetCatalog, AssetError, AssetId, AssetRecord, ChunkStore, ContentHash, ContentStore,
    MemoryVolume, MountId,
};

fn record(id: u64, kind: &str, chunks: &[&[u8]]) -> (AssetRecord, Vec<ContentHash>) {
    let hashes: Vec<ContentHash> = chunks.iter().map(ContentHash::hash).collect();
    (
        AssetRecord {
            id: AssetId(id),
            kind: kind.to_string(),
            format: kind.to_string(),
            format_version: 1,
            chunks: hashes.clone(),
            size_hint: chunks.iter().map(|bytes| bytes.len() as u64).sum(),
            dependencies: Vec::new(),
        },
        hashes,
    )
}

fn volume_with_chunks(chunks: &[(&[u8], ContentHash)]) -> MemoryVolume {
    let mut volume = MemoryVolume::new();
    for (bytes, hash) in chunks {
        volume
            .insert(ChunkStore::locator_for(hash), bytes.to_vec())
            .unwrap();
    }
    volume
}

#[test]
fn content_store_resolves_layers_loads_chunks_and_manages_handles() {
    let (low_record, low_hashes) = record(1, "test.kind", &[b"hello ", b"low"]);
    let (other_record, other_hashes) = record(2, "test.other", &[b"other"]);
    let low_volume = volume_with_chunks(&[
        (b"hello ", low_hashes[0]),
        (b"low", low_hashes[1]),
        (b"other", other_hashes[0]),
    ]);
    let mut low_catalog = AssetCatalog::new(1);
    low_catalog.insert(low_record.clone());
    low_catalog.insert(other_record.clone());
    assert_eq!(low_catalog.generation(), 1);
    assert_eq!(low_catalog.len(), 2);
    assert!(low_catalog.get(AssetId(1)).is_some());

    let (high_record, high_hashes) = record(1, "test.kind", &[b"hello ", b"high"]);
    let high_volume = volume_with_chunks(&[(b"hello ", high_hashes[0]), (b"high", high_hashes[1])]);
    let mut high_catalog = AssetCatalog::new(2);
    high_catalog.insert(high_record);

    let mut store = ContentStore::new();
    let low_mount = store
        .mount(Arc::new(low_volume), Arc::new(low_catalog), 1)
        .unwrap();
    let high_mount = store
        .mount(Arc::new(high_volume), Arc::new(high_catalog), 2)
        .unwrap();
    assert_eq!(store.mount_count(), 2);

    let resolved = store.resolve_record(AssetId(1)).unwrap().unwrap();
    assert_eq!(resolved.mount_id, high_mount);
    assert_eq!(resolved.catalog_generation, 2);
    let loaded = store.load_asset(AssetId(1)).unwrap();
    assert_eq!(loaded.record.id, AssetId(1));
    assert_eq!(loaded.record.kind, "test.kind");
    assert_eq!(loaded.bytes, b"hello high");
    assert_eq!(loaded.mount_id, high_mount);
    assert_eq!(loaded.catalog_generation, 2);
    assert_eq!(store.load_asset(AssetId(2)).unwrap().bytes, b"other");

    let handle = store.allocate_handle(AssetId(1)).unwrap();
    assert_eq!(store.resolve_handle(handle), Some(AssetId(1)));
    assert_eq!(store.handle_count(), 1);
    assert_eq!(store.release_handle(handle), Some(AssetId(1)));
    assert_eq!(store.resolve_handle(handle), None);
    assert_eq!(store.release_handle(handle), None);
    let replacement = store.allocate_handle(AssetId(2)).unwrap();
    assert_eq!(replacement.index, handle.index);
    assert_eq!(replacement.generation, handle.generation + 1);
    assert!(matches!(
        store.allocate_handle(AssetId(99)),
        Err(AssetError::NotFound(_))
    ));
    assert!(matches!(
        store.load_asset(AssetId(99)),
        Err(AssetError::NotFound(_))
    ));

    assert!(store.unmount(high_mount));
    assert!(!store.unmount(high_mount));
    let fallback = store.load_asset(AssetId(1)).unwrap();
    assert_eq!(fallback.bytes, b"hello low");
    assert_eq!(fallback.mount_id, low_mount);
    assert_eq!(fallback.catalog_generation, 1);
    assert!(store.unmount(low_mount));
    assert!(store.load_asset(AssetId(1)).is_err());
}

#[test]
fn content_store_reports_equal_priority_conflicts_and_hash_mismatches() {
    let (first_record, first_hashes) = record(1, "test.kind", &[b"first"]);
    let (second_record, second_hashes) = record(1, "test.other", &[b"second"]);
    let first_volume = volume_with_chunks(&[(b"first", first_hashes[0])]);
    let second_volume = volume_with_chunks(&[(b"second", second_hashes[0])]);
    let mut first_catalog = AssetCatalog::new(1);
    first_catalog.insert(first_record);
    let mut second_catalog = AssetCatalog::new(1);
    second_catalog.insert(second_record);
    let mut store = ContentStore::new();
    store
        .mount(Arc::new(first_volume), Arc::new(first_catalog), 5)
        .unwrap();
    store
        .mount(Arc::new(second_volume), Arc::new(second_catalog), 5)
        .unwrap();
    assert!(matches!(
        store.resolve_record(AssetId(1)),
        Err(AssetError::CatalogConflict {
            asset_id: AssetId(1),
            priority: 5
        })
    ));

    let (tampered_record, tampered_hashes) = record(3, "test.kind", &[b"original"]);
    let mut tampered_volume = MemoryVolume::new();
    tampered_volume
        .insert(
            ChunkStore::locator_for(&tampered_hashes[0]),
            b"modified".to_vec(),
        )
        .unwrap();
    let mut tampered_catalog = AssetCatalog::new(1);
    tampered_catalog.insert(tampered_record);
    let mut tampered_store = ContentStore::new();
    tampered_store
        .mount(Arc::new(tampered_volume), Arc::new(tampered_catalog), 1)
        .unwrap();
    assert!(matches!(
        tampered_store.load_asset(AssetId(3)),
        Err(AssetError::HashMismatch { .. })
    ));
    assert_eq!(
        tampered_store
            .resolve_record(AssetId(3))
            .unwrap()
            .unwrap()
            .record
            .id,
        AssetId(3)
    );
    assert_eq!(ContentHash::hash(b"first"), first_hashes[0]);
}

#[test]
fn catalog_generation_replacement_keeps_inflight_requests_and_scopes_on_old_generation() {
    use resonate_task::{TaskRuntime, TaskRuntimeConfig};

    let (v1_record, v1_hashes) = record(1, "test.kind", &[b"version-1"]);
    let (v2_record, v2_hashes) = record(1, "test.kind", &[b"version-2"]);
    let volume = volume_with_chunks(&[(b"version-1", v1_hashes[0]), (b"version-2", v2_hashes[0])]);
    let mut catalog1 = AssetCatalog::new(10);
    catalog1.insert(v1_record);
    let mut catalog2 = AssetCatalog::new(11);
    catalog2.insert(v2_record);

    let mut store = ContentStore::new();
    let mount = store
        .mount(Arc::new(volume), Arc::new(catalog1), 0)
        .unwrap();
    assert_eq!(store.catalog_generation(mount), Some(10));
    assert_eq!(store.catalog_generation(MountId(99)), None);

    let runtime = TaskRuntime::new(TaskRuntimeConfig::default().with_worker_count(2, 1));
    let scope = store.create_scope(&runtime, &[AssetId(1)]).unwrap();
    let inflight = store.load_asset_async(&runtime, AssetId(1)).unwrap();

    let previous = store
        .replace_catalog(mount, Arc::new(catalog2))
        .unwrap()
        .unwrap();
    assert_eq!(previous.generation(), 10);
    assert_eq!(store.catalog_generation(mount), Some(11));
    assert!(
        store
            .replace_catalog(MountId(99), Arc::new(AssetCatalog::new(1)))
            .unwrap()
            .is_none()
    );

    let old = inflight.wait().unwrap();
    assert_eq!(old.bytes, b"version-1");
    assert_eq!(old.catalog_generation, 10);
    assert_eq!(scope.wait(), resonate_assets::AssetScopeState::Ready);
    let scoped = scope.loaded_asset(AssetId(1)).unwrap();
    assert_eq!(scoped.bytes, b"version-1");
    assert_eq!(scoped.catalog_generation, 10);

    let fresh = store.load_asset(AssetId(1)).unwrap();
    assert_eq!(fresh.bytes, b"version-2");
    assert_eq!(fresh.catalog_generation, 11);
    assert_eq!(
        store
            .resolve_record(AssetId(1))
            .unwrap()
            .unwrap()
            .catalog_generation,
        11
    );
    drop(runtime);
}
