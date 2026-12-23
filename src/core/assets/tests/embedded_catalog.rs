use std::sync::Arc;

use resonate_assets::{
    AssetError, AssetFormatRegistry, AssetId, AssetKindRegistry, AssetRecord, AssetService,
    CatalogFile, ChunkStore, ContentHash, MemoryVolume,
};

fn record(id: u64, bytes: &[u8]) -> (AssetRecord, ContentHash) {
    let hash = ContentHash::hash(bytes);
    (
        AssetRecord {
            id: AssetId(id),
            kind: "test.embedded".to_string(),
            format: "test.embedded".to_string(),
            format_version: 1,
            chunks: vec![hash],
            size_hint: bytes.len() as u64,
            dependencies: Vec::new(),
        },
        hash,
    )
}

fn embedded(catalog: &CatalogFile, payloads: &[(&[u8], ContentHash)]) -> (Vec<u8>, MemoryVolume) {
    let bytes = catalog.encode().unwrap();
    let mut volume = MemoryVolume::new();
    for (payload, hash) in payloads {
        volume
            .insert(ChunkStore::locator_for(hash), payload.to_vec())
            .unwrap();
    }
    (bytes, volume)
}

fn service() -> AssetService {
    AssetService::new(AssetKindRegistry::new(), AssetFormatRegistry::new())
}

#[test]
fn embedded_catalog_mounts_from_bytes_and_memory_volume() {
    let (asset, hash) = record(7, b"fallback");
    let catalog = CatalogFile {
        generation: 1,
        compatibility: Default::default(),
        records: vec![asset],
    };
    let (catalog_bytes, volume) = embedded(&catalog, &[(b"fallback", hash)]);

    let mut service = service();
    service
        .mount_embedded(Arc::new(volume), &catalog_bytes, 0)
        .unwrap();
    let loaded = service.load_raw(AssetId(7)).unwrap();
    assert_eq!(loaded.bytes, b"fallback");
}

#[test]
fn higher_priority_embedded_catalog_overrides_engine_defaults() {
    let (engine_asset, engine_hash) = record(7, b"engine");
    let engine_catalog = CatalogFile {
        generation: 1,
        compatibility: Default::default(),
        records: vec![engine_asset],
    };
    let (engine_bytes, engine_volume) = embedded(&engine_catalog, &[(b"engine", engine_hash)]);

    let (project_asset, project_hash) = record(7, b"project");
    let project_catalog = CatalogFile {
        generation: 2,
        compatibility: Default::default(),
        records: vec![project_asset],
    };
    let (project_bytes, project_volume) = embedded(&project_catalog, &[(b"project", project_hash)]);

    let mut service = service();
    service
        .mount_embedded(Arc::new(engine_volume), &engine_bytes, 0)
        .unwrap();
    assert_eq!(service.load_raw(AssetId(7)).unwrap().bytes, b"engine");
    service
        .mount_embedded(Arc::new(project_volume), &project_bytes, 1)
        .unwrap();
    assert_eq!(service.load_raw(AssetId(7)).unwrap().bytes, b"project");

    let (conflict_asset, conflict_hash) = record(7, b"conflict");
    let conflict_catalog = CatalogFile {
        generation: 3,
        compatibility: Default::default(),
        records: vec![conflict_asset],
    };
    let (conflict_bytes, conflict_volume) =
        embedded(&conflict_catalog, &[(b"conflict", conflict_hash)]);
    service
        .mount_embedded(Arc::new(conflict_volume), &conflict_bytes, 1)
        .unwrap();
    assert!(matches!(
        service.load_raw(AssetId(7)),
        Err(AssetError::CatalogConflict { .. })
    ));
}

#[test]
fn embedded_catalog_rejects_malformed_bytes() {
    let mut service = service();
    assert!(
        service
            .mount_embedded(Arc::new(MemoryVolume::new()), b"not a catalog", 0)
            .is_err()
    );
}
