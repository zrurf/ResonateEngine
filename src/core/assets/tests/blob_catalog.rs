use std::sync::Arc;

use resonate_assets::{
    AssetCatalog, AssetDependency, AssetDependencyKind, AssetError, AssetFormatDescriptor,
    AssetFormatRegistry, AssetId, AssetKindDescriptor, AssetKindRegistry, AssetRecord,
    AssetService, BlobBuilder, BlobStore, CatalogCompatibility, CatalogFile, ContentHash,
    ContentStore, CookedPayloadDecoder, DecodedPayload, PayloadContainer, RawVolume,
};

const TEST_KIND: &str = "test.catalog_blob";

#[derive(Debug)]
struct BlobDecoder;

impl CookedPayloadDecoder for BlobDecoder {
    fn decode(&self, payload: &[u8]) -> Result<DecodedPayload, AssetError> {
        Ok(Box::new(payload.to_vec()))
    }
}

fn test_kind_registry() -> AssetKindRegistry {
    let mut registry = AssetKindRegistry::new();
    registry
        .register(AssetKindDescriptor::new(TEST_KIND, 1).with_format(TEST_KIND))
        .unwrap();
    registry
}

fn test_format_registry() -> AssetFormatRegistry {
    let mut registry = AssetFormatRegistry::new();
    registry
        .register(
            AssetFormatDescriptor::new(TEST_KIND, 1, Arc::new(BlobDecoder))
                .with_container(PayloadContainer::Rasset),
        )
        .unwrap();
    registry
}

fn sample_record(id: u64, payload_hash: ContentHash) -> AssetRecord {
    AssetRecord {
        id: AssetId(id),
        kind: TEST_KIND.to_string(),
        format: TEST_KIND.to_string(),
        format_version: 1,
        chunks: vec![payload_hash],
        size_hint: 160,
        dependencies: vec![AssetDependency {
            asset_id: AssetId(1),
            kind: AssetDependencyKind::Strong,
        }],
    }
}

#[test]
fn catalog_file_round_trips_deterministically_and_rejects_corruption() {
    let hash = ContentHash::hash(b"chunk");
    let mut catalog = AssetCatalog::with_compatibility(
        7,
        CatalogCompatibility {
            format_version: 1,
            engine_version: Some("0.1.0".to_string()),
            target_platform: Some("windows-x64".to_string()),
        },
    );
    catalog.insert(sample_record(2, hash));
    catalog.insert(sample_record(1, hash));
    let file = CatalogFile::from_catalog(&catalog);
    let bytes = file.encode().unwrap();
    assert_eq!(&bytes[..8], b"RSCAT\0\0\0");
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 1);
    assert_eq!(
        &bytes[bytes.len() - 32..],
        blake3::hash(&bytes[..bytes.len() - 32]).as_bytes()
    );
    let decoded = CatalogFile::decode(&bytes).unwrap();
    assert_eq!(decoded, file);
    assert_eq!(decoded.records[0].id.0, 1);
    assert_eq!(decoded.records[1].id.0, 2);
    assert_eq!(decoded.encode().unwrap(), bytes);

    let restored = decoded.to_catalog();
    assert_eq!(restored.generation(), 7);
    assert_eq!(restored.compatibility(), catalog.compatibility());
    assert_eq!(restored.get(AssetId(2)).unwrap().dependencies.len(), 1);

    let mut bad_checksum = bytes.clone();
    let last = bad_checksum.len() - 1;
    bad_checksum[last] ^= 0x01;
    assert!(matches!(
        CatalogFile::decode(&bad_checksum),
        Err(AssetError::InvalidCatalog(message)) if message.contains("checksum")
    ));

    let mut bad_version = bytes.clone();
    bad_version[8..12].copy_from_slice(&2u32.to_le_bytes());
    let body_len = bad_version.len() - 32;
    let checksum = blake3::hash(&bad_version[..body_len]);
    bad_version[body_len..].copy_from_slice(checksum.as_bytes());
    assert!(matches!(
        CatalogFile::decode(&bad_version),
        Err(AssetError::InvalidCatalog(message)) if message.contains("version")
    ));

    let duplicate = CatalogFile {
        generation: 1,
        compatibility: CatalogCompatibility::default(),
        records: vec![sample_record(1, hash), sample_record(1, hash)],
    };
    assert!(matches!(
        duplicate.encode(),
        Err(AssetError::InvalidCatalog(message)) if message.contains("duplicate")
    ));
}

#[test]
fn blob_builder_dedups_and_encodes_deterministically() {
    let mut builder = BlobBuilder::new();
    let alpha = builder.add_chunk(b"alpha");
    assert_eq!(builder.add_chunk(b"alpha"), alpha);
    let beta = builder.add_chunk(b"beta");
    assert_eq!(builder.chunk_count(), 2);

    let encoded = builder.encode().unwrap();
    assert_eq!(encoded.entries.len(), 2);
    assert_eq!(&encoded.bytes[..8], b"RSBLOB\0\0");
    assert_eq!(
        u32::from_le_bytes(encoded.bytes[8..12].try_into().unwrap()),
        1
    );
    assert_eq!(
        u64::from_le_bytes(encoded.bytes[56..64].try_into().unwrap()) as usize,
        encoded.bytes.len()
    );
    assert_eq!(encoded.id, ContentHash::hash(&encoded.bytes));
    assert!(encoded.entries[0].hash < encoded.entries[1].hash);
    for entry in &encoded.entries {
        assert!(entry.offset.is_multiple_of(16));
        let end = (entry.offset + entry.length) as usize;
        let expected: &[u8] = if entry.hash == alpha {
            b"alpha"
        } else {
            assert_eq!(entry.hash, beta);
            b"beta"
        };
        assert_eq!(&encoded.bytes[entry.offset as usize..end], expected);
    }
    let again = builder.encode().unwrap();
    assert_eq!(encoded, again);
}

#[test]
fn blob_store_packs_multiple_chunks_into_offset_indexed_blobs() {
    let temp = tempfile::tempdir().unwrap();
    let content_root = temp.path().join("content");
    let store = BlobStore::open(&content_root).unwrap();

    let payload = b"payload bytes";
    let artifact = resonate_assets::encode_rasset(TEST_KIND, 1, payload).unwrap();
    let artifact_hex = ContentHash::hash(&artifact).to_hex();
    let second = b"second chunk".to_vec();
    let third = b"third chunk".to_vec();
    let written = store
        .write_blob_chunks(&[artifact.clone(), second.clone(), third.clone()])
        .unwrap();
    assert_eq!(written.chunk_count, 3);
    let wrote = ContentHash::hash(&artifact);
    assert_eq!(wrote.to_hex(), artifact_hex);
    assert!(store.contains_chunk(&wrote).unwrap());
    assert_eq!(store.read_chunk(&wrote).unwrap(), artifact);
    assert_eq!(store.write_chunk(&artifact).unwrap(), wrote);
    assert_eq!(
        std::fs::read_dir(store.blobs_dir()).unwrap().count(),
        1,
        "three logical chunks should share one blob"
    );

    let location = store.chunk_location(&wrote).unwrap();
    let second_hash = ContentHash::hash(&second);
    let third_hash = ContentHash::hash(&third);
    let second_location = store.chunk_location(&second_hash).unwrap();
    let third_location = store.chunk_location(&third_hash).unwrap();
    assert_eq!(location.length, artifact.len() as u64);
    assert_eq!(location.blob, written.blob);
    assert_eq!(second_location.blob, written.blob);
    assert_eq!(third_location.blob, written.blob);
    assert!(location.offset.is_multiple_of(16));
    assert!(second_location.offset.is_multiple_of(16));
    assert!(third_location.offset.is_multiple_of(16));
    assert_ne!(location.offset, second_location.offset);
    assert_ne!(second_location.offset, third_location.offset);
    assert_ne!(location.offset, third_location.offset);
    let blob_path = store.blob_path(&location.blob);
    assert!(blob_path.is_file());
    assert_eq!(
        blob_path.file_stem().unwrap().to_string_lossy(),
        location.blob.to_hex()
    );
    assert_eq!(
        blob_path.extension().and_then(|ext| ext.to_str()),
        Some("rblob")
    );
    let blob_bytes = std::fs::read(&blob_path).unwrap();
    assert_eq!(&blob_bytes[..8], b"RSBLOB\0\0");
    assert_eq!(ContentHash::hash(&blob_bytes), location.blob);
    assert_eq!(
        &blob_bytes[location.offset as usize..(location.offset + location.length) as usize],
        artifact.as_slice()
    );
    assert_eq!(store.read_chunk(&second_hash).unwrap(), second);
    assert_eq!(store.read_chunk(&third_hash).unwrap(), third);

    let reopened = BlobStore::open(store.root()).unwrap();
    assert_eq!(reopened.chunk_location(&wrote), Some(location));
    assert_eq!(reopened.chunk_location(&second_hash), Some(second_location));
    assert_eq!(reopened.chunk_location(&third_hash), Some(third_location));

    let mut catalog = AssetCatalog::new(3);
    catalog.insert(sample_record(42, wrote));
    let encoded = CatalogFile::from_catalog(&catalog);
    let catalog_path = content_root.join("base.rscat");
    encoded.write_to_path(&catalog_path).unwrap();
    assert_eq!(CatalogFile::read_from_path(&catalog_path).unwrap(), encoded);

    let mut store_mount = ContentStore::new()
        .with_kind_registry(test_kind_registry())
        .with_format_registry(test_format_registry());
    let catalog = CatalogFile::read_from_path(&catalog_path)
        .unwrap()
        .to_catalog();
    let mount = store_mount.mount(store.volume(), Arc::new(catalog), 0);
    assert!(mount.is_ok());
    let decoded = store_mount.load_decoded_asset(AssetId(42)).unwrap();
    assert_eq!(decoded.kind_id, TEST_KIND);
    assert_eq!(decoded.format_id, TEST_KIND);
    assert_eq!(decoded.format_version, 1);
    assert_eq!(decoded.container, PayloadContainer::Rasset);
    assert_eq!(
        decoded.content_blake3,
        *ContentHash::hash(payload).as_bytes()
    );
    assert_eq!(decoded.downcast_ref::<Vec<u8>>().unwrap(), payload);

    // Corrupting one payload byte inside the blob is detected on read.
    let mut corrupt = blob_bytes.clone();
    corrupt[location.offset as usize] ^= 0xFF;
    std::fs::write(&blob_path, &corrupt).unwrap();
    assert!(matches!(
        store.read_chunk(&wrote),
        Err(AssetError::HashMismatch { .. })
    ));
    let reopened_after_corruption = BlobStore::open(store.root()).unwrap();
    assert_eq!(
        reopened_after_corruption.chunk_location(&wrote),
        Some(location)
    );
    assert!(matches!(
        reopened_after_corruption.read_chunk(&wrote),
        Err(AssetError::HashMismatch { .. })
    ));

    // RawVolume alone can still be used directly with ContentStore.
    let _raw = RawVolume::new(store.root());
}

#[test]
fn blob_store_rejects_corrupt_blob_header() {
    let temp = tempfile::tempdir().unwrap();
    let store = BlobStore::open(temp.path().join("content")).unwrap();
    let hash = store.write_chunk(b"chunk").unwrap();
    let location = store.chunk_location(&hash).unwrap();
    let path = store.blob_path(&location.blob);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[0] ^= 0xFF;
    std::fs::write(&path, bytes).unwrap();
    assert!(matches!(
        BlobStore::open(store.root()),
        Err(AssetError::InvalidBlobContainer(_))
    ));
}

#[test]
fn multiple_catalogs_and_content_roots_mount_with_explicit_paths() {
    fn record(id: u64, hash: ContentHash) -> AssetRecord {
        AssetRecord {
            id: AssetId(id),
            kind: TEST_KIND.to_string(),
            format: TEST_KIND.to_string(),
            format_version: 1,
            chunks: vec![hash],
            size_hint: 160,
            dependencies: Vec::new(),
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let base_root = temp.path().join("base-content");
    let base_store = BlobStore::open(&base_root).unwrap();
    let base_artifact = resonate_assets::encode_rasset(TEST_KIND, 1, b"base payload").unwrap();
    let base_hash = base_store.write_chunk(&base_artifact).unwrap();
    let base_catalog = CatalogFile {
        generation: 1,
        compatibility: CatalogCompatibility::default(),
        records: vec![record(1, base_hash)],
    };
    let base_catalog_path = base_root.join("base.rscat");
    base_catalog.write_to_path(&base_catalog_path).unwrap();

    let dlc_root = temp.path().join("dlc-content");
    let dlc_store = BlobStore::open(&dlc_root).unwrap();
    let dlc_artifact = resonate_assets::encode_rasset(TEST_KIND, 1, b"dlc payload").unwrap();
    let dlc_hash = dlc_store.write_chunk(&dlc_artifact).unwrap();
    let dlc_catalog = CatalogFile {
        generation: 1,
        compatibility: CatalogCompatibility::default(),
        records: vec![record(2, dlc_hash)],
    };
    let dlc_catalog_path = dlc_root.join("dlc.snow.rscat");
    dlc_catalog.write_to_path(&dlc_catalog_path).unwrap();

    let mut service = AssetService::new(test_kind_registry(), test_format_registry());
    service
        .mount_content(&base_store, &base_catalog_path, 0)
        .unwrap();
    service
        .mount_content(&dlc_store, &dlc_catalog_path, 10)
        .unwrap();
    assert_eq!(service.load_raw(AssetId(1)).unwrap().bytes, base_artifact);
    assert_eq!(service.load_raw(AssetId(2)).unwrap().bytes, dlc_artifact);

    // Multiple catalogs can also share one content root and blob pool.
    let shared_root = temp.path().join("shared-content");
    let shared_store = BlobStore::open(&shared_root).unwrap();
    let first_artifact = resonate_assets::encode_rasset(TEST_KIND, 1, b"first").unwrap();
    let second_artifact = resonate_assets::encode_rasset(TEST_KIND, 1, b"second").unwrap();
    let first_hash = shared_store.write_chunk(&first_artifact).unwrap();
    let second_hash = shared_store.write_chunk(&second_artifact).unwrap();
    let first_catalog_path = shared_root.join("base.rscat");
    CatalogFile {
        generation: 1,
        compatibility: CatalogCompatibility::default(),
        records: vec![record(10, first_hash)],
    }
    .write_to_path(&first_catalog_path)
    .unwrap();
    let second_catalog_path = shared_root.join("dlc.rscat");
    CatalogFile {
        generation: 1,
        compatibility: CatalogCompatibility::default(),
        records: vec![record(11, second_hash)],
    }
    .write_to_path(&second_catalog_path)
    .unwrap();
    let mut shared_service = AssetService::new(test_kind_registry(), test_format_registry());
    shared_service
        .mount_content(&shared_store, &first_catalog_path, 0)
        .unwrap();
    shared_service
        .mount_content(&shared_store, &second_catalog_path, 10)
        .unwrap();
    assert_eq!(
        shared_service.load_raw(AssetId(10)).unwrap().bytes,
        first_artifact
    );
    assert_eq!(
        shared_service.load_raw(AssetId(11)).unwrap().bytes,
        second_artifact
    );
}
